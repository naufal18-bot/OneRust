#include "fileviewonerustplugin.hpp"

#include <KPluginFactory>
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QMetaObject>
#include <sys/xattr.h>

static QString systemdEscapePath(const QString& absPath) {
    QString cleaned = QDir::cleanPath(absPath);
    if (cleaned.startsWith('/')) {
        cleaned.remove(0, 1);
    }
    QString out;
    const QByteArray utf8 = cleaned.toUtf8();
    for (int i = 0; i < utf8.size(); ++i) {
        const unsigned char c = static_cast<unsigned char>(utf8.at(i));
        if (c == '/') {
            out += '-';
        } else if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
                   (c >= '0' && c <= '9') || c == '_' || (c == '.' && i > 0)) {
            out += QChar::fromLatin1(static_cast<char>(c));
        } else {
            out += QString::asprintf("\\x%02x", c);
        }
    }
    return out;
}

static QString unescapeMountField(const QString& raw) {
    QString s = raw;
    s.replace(QStringLiteral("\\040"), QStringLiteral(" "));
    s.replace(QStringLiteral("\\011"), QStringLiteral("\t"));
    s.replace(QStringLiteral("\\012"), QStringLiteral("\n"));
    s.replace(QStringLiteral("\\134"), QStringLiteral("\\"));
    return s;
}

FileViewOneRustPlugin::FileViewOneRustPlugin(QObject* parent, const QVariantList& args)
    : KVersionControlPlugin(parent) {
    Q_UNUSED(args);
}

QString FileViewOneRustPlugin::fileName() const {
    return QStringLiteral(".xdg-volume-info");
}

QString FileViewOneRustPlugin::findActiveMountForPath(const QString& path) const {
    const qint64 nowMs = QDateTime::currentMSecsSinceEpoch();
    if (nowMs - m_lastMountCheckMs > 1500) {
        m_cachedMounts.clear();
        QFile mounts(QStringLiteral("/proc/self/mounts"));
        if (mounts.open(QIODevice::ReadOnly)) {
            const QByteArray raw = mounts.readAll();
            for (const QByteArray& lineBytes : raw.split('\n')) {
                const QString line = QString::fromUtf8(lineBytes);
                const QStringList parts = line.split(' ');
                if (parts.size() >= 3 &&
                    (parts[0] == QLatin1String("onerust") ||
                     parts[2] == QLatin1String("fuse.onerust"))) {
                    m_cachedMounts.append(unescapeMountField(parts[1]));
                }
            }
        }
        m_lastMountCheckMs = nowMs;
    }

    const QString clean = QDir::cleanPath(path);
    QString best;
    for (const QString& mnt : m_cachedMounts) {
        if (clean == mnt || clean.startsWith(mnt + '/')) {
            if (mnt.length() > best.length()) {
                best = mnt;
            }
        }
    }
    return best;
}

QString FileViewOneRustPlugin::localRepositoryRoot(const QString& directory) const {
    return findActiveMountForPath(directory);
}

void FileViewOneRustPlugin::queueWatchMountCacheDir(const QString& mountpoint) {
    if (mountpoint.isEmpty()) {
        return;
    }
    const QString escaped = systemdEscapePath(mountpoint);
    const QString cacheDir = QDir::homePath() + QStringLiteral("/.cache/onerust/") + escaped;
    // beginRetrieval() runs on Dolphin's UpdateItemStatesThread; QFileSystemWatcher must
    // be mutated on the plugin's Qt main thread so inotify events emit itemVersionsChanged().
    QMetaObject::invokeMethod(
        this,
        [this, cacheDir]() {
            if (!m_watcher) {
                m_watcher = new QFileSystemWatcher(this);
                connect(m_watcher, &QFileSystemWatcher::directoryChanged,
                        this, &FileViewOneRustPlugin::onCacheDirChanged);
            }
            if (QFileInfo::exists(cacheDir) && !m_watcher->directories().contains(cacheDir)) {
                m_watcher->addPath(cacheDir);
            }
        },
        Qt::QueuedConnection);
}

void FileViewOneRustPlugin::onCacheDirChanged(const QString& path) {
    Q_UNUSED(path);
    Q_EMIT itemVersionsChanged();
}

bool FileViewOneRustPlugin::beginRetrieval(const QString& directory) {
    m_currentMount = findActiveMountForPath(directory);
    if (m_currentMount.isEmpty()) {
        return false;
    }
    queueWatchMountCacheDir(m_currentMount);
    return true;
}

void FileViewOneRustPlugin::endRetrieval() {
}

KVersionControlPlugin::ItemVersion FileViewOneRustPlugin::itemVersion(const KFileItem& item) const {
    const QString localPath = item.localPath();
    if (localPath.isEmpty()) {
        return UnversionedVersion;
    }
    const QByteArray cPath = QFile::encodeName(localPath);
    char buf[64] = {0};
    ssize_t n = ::lgetxattr(cPath.constData(), "user.onerust.state", buf, sizeof(buf) - 1);
    if (n <= 0) {
        return UnversionedVersion;
    }
    const QByteArray state(buf, static_cast<int>(n));
    if (state == "cached") {
        return NormalVersion;
    }
    if (state == "cloud") {
        return UpdateRequiredVersion;
    }
    if (state == "downloading") {
        return AddedVersion;
    }
    if (state == "dirty") {
        return LocallyModifiedVersion;
    }
    return UnversionedVersion;
}

QList<QAction*> FileViewOneRustPlugin::versionControlActions(const KFileItemList& items) const {
    Q_UNUSED(items);
    return {};
}

QList<QAction*> FileViewOneRustPlugin::outOfVersionControlActions(const KFileItemList& items) const {
    Q_UNUSED(items);
    return {};
}

K_PLUGIN_CLASS_WITH_JSON(FileViewOneRustPlugin, "fileviewonerustplugin.json")

#include "fileviewonerustplugin.moc"
