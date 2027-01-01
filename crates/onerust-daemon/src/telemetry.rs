use std::io::{self, Write};
use std::sync::mpsc::{self, SyncSender};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const LOG_CHANNEL_CAPACITY: usize = 512;

/// Non-blocking, drop-on-backpressure writer for terminal stdout.
///
/// Running a FUSE daemon from a file manager's embedded terminal (e.g. Dolphin's Konsole
/// panel) can stall `write(stdout)` inside `n_tty_write` if the UI blocks on a FUSE syscall.
/// Dropping excess log bytes off the FUSE/Tokio threads prevents that PTY deadlock.
#[derive(Clone)]
struct LossyStdoutWriter {
    tx: SyncSender<Vec<u8>>,
}

impl LossyStdoutWriter {
    fn spawn() -> Self {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(LOG_CHANNEL_CAPACITY);
        let _ = std::thread::Builder::new()
            .name("onerust-log".to_string())
            .spawn(move || {
                for first in &rx {
                    let stdout = io::stdout();
                    let mut handle = stdout.lock();
                    if handle.write_all(&first).is_err() {
                        break;
                    }
                    // Drain any queued bursts while holding the lock, then release before blocking on rx.
                    while let Ok(next) = rx.try_recv() {
                        if handle.write_all(&next).is_err() {
                            return;
                        }
                    }
                    let _ = handle.flush();
                }
            });
        Self { tx }
    }
}

struct LossyLineWriter {
    tx: SyncSender<Vec<u8>>,
    buf: Vec<u8>,
}

impl Write for LossyLineWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len() < 16 * 1024 {
            self.buf.extend_from_slice(data);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            let chunk = std::mem::take(&mut self.buf);
            let _ = self.tx.try_send(chunk);
        }
        Ok(())
    }
}

impl Drop for LossyLineWriter {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

impl<'a> MakeWriter<'a> for LossyStdoutWriter {
    type Writer = LossyLineWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LossyLineWriter {
            tx: self.tx.clone(),
            buf: Vec::with_capacity(256),
        }
    }
}

/// Maps upstream log level names (`fatal | error | warn | info | debug | trace`)
/// to `tracing` filter directives, falling back to `info` on unknown values.
pub fn parse_log_filter(level: &str) -> EnvFilter {
    let directive = match level.trim().to_ascii_lowercase().as_str() {
        "fatal" | "error" => "error",
        "warn" | "warning" => "warn",
        "info" => "info,h2=warn,hyper_util=warn,hyper=warn,rustls=warn",
        "debug" => "debug,h2=warn,hyper_util=warn,hyper=warn,rustls=warn",
        "trace" => "trace",
        _ => "info,h2=warn,hyper_util=warn,hyper=warn,rustls=warn",
    };
    EnvFilter::try_new(directive).unwrap_or_else(|_| EnvFilter::new("info"))
}

pub fn init_tracing(level: &str) {
    let filter = parse_log_filter(level);
    let journald = tracing_journald::layer().ok();
    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_writer(LossyStdoutWriter::spawn())
        .with_target(true);

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(journald)
        .with(fmt_layer)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossy_stdout_never_blocks_when_receiver_is_slow_or_full() {
        let (tx, _rx) = mpsc::sync_channel::<Vec<u8>>(2);
        let maker = LossyStdoutWriter { tx };
        for _ in 0..1000 {
            let mut w = maker.make_writer();
            w.write_all(b"test log line\n").unwrap();
        }
    }

    #[test]
    fn lossy_stdout_does_not_hold_stdout_lock_while_idle() {
        let maker = LossyStdoutWriter::spawn();
        let mut w = maker.make_writer();
        w.write_all(b"async chunk\n").unwrap();
        drop(w);
        std::thread::sleep(std::time::Duration::from_millis(30));
        // Must not deadlock acquiring std::io::stdout().lock() when background logger is idle.
        let mut lock = io::stdout().lock();
        lock.write_all(b"").unwrap();
    }

    #[test]
    fn parses_expected_log_levels() {
        let info = parse_log_filter("info").to_string();
        assert!(info.contains("info"));
        let fallback = parse_log_filter("unknown").to_string();
        assert!(fallback.contains("info"));
    }
}
