use std::ffi::{CStr, CString, c_char};
use std::process::ExitCode;
use clap::Parser;

unsafe extern "C" {
    fn onerust_webview_auth(
        auth_url: *const c_char,
        redirect_prefix: *const c_char,
        title: *const c_char,
    ) -> *mut c_char;
    fn onerust_free_str(ptr: *mut c_char);
}

#[derive(Debug, Parser)]
#[command(
    name = "onerust-auth",
    about = "Standalone WebKit2GTK popup authenticator for OneRust"
)]
struct Args {
    /// Full OAuth2 authorization URL
    #[arg(long)]
    auth_url: String,

    /// Redirect URL prefix to intercept (e.g. https://login.live.com/oauth20_desktop.srf)
    #[arg(long, default_value = "https://login.live.com/oauth20_desktop.srf")]
    redirect_prefix: String,

    /// Window title
    #[arg(long, default_value = "OneRust — Sign in to Microsoft OneDrive")]
    title: String,
}

fn main() -> ExitCode {
    let args = Args::parse();

    let Ok(c_url) = CString::new(args.auth_url) else {
        eprintln!("invalid auth-url");
        return ExitCode::from(2);
    };
    let Ok(c_prefix) = CString::new(args.redirect_prefix) else {
        eprintln!("invalid redirect-prefix");
        return ExitCode::from(2);
    };
    let Ok(c_title) = CString::new(args.title) else {
        eprintln!("invalid title");
        return ExitCode::from(2);
    };

    let ptr = unsafe { onerust_webview_auth(c_url.as_ptr(), c_prefix.as_ptr(), c_title.as_ptr()) };
    if ptr.is_null() {
        eprintln!("authentication canceled or graphical display unavailable");
        return ExitCode::from(1);
    }

    let captured = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    unsafe { onerust_free_str(ptr) };
    println!("{captured}");
    ExitCode::SUCCESS
}
