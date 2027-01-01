#pragma once

#include "kversioncontrolplugin.h"

#include <QFileSystemWatcher>
#include <QStringList>
#include <QVariantList>

class FileViewOneRustPlugin : public KVersionControlPlugin {
    Q_OBJECT
public:
    explicit FileViewOneRustPlugin(QObject* parent = nullptr, const QVariantList& args = QVariantList());
    ~FileViewOneRustPlugin() override = default;

    QString fileName() const override;
    QString localRepositoryRoot(const QString& directory) const override;
    bool beginRetrieval(const QString& directory) override;
    void endRetrieval() override;
    ItemVersion itemVersion(const KFileItem& item) const override;
    QList<QAction*> versionControlActions(const KFileItemList& items) const override;
    QList<QAction*> outOfVersionControlActions(const KFileItemList& items) const override;

private Q_SLOTS:
    void onCacheDirChanged(const QString& path);

private:
    QString findActiveMountForPath(const QString& path) const;
    void queueWatchMountCacheDir(const QString& mountpoint);

    QString m_currentMount;
    mutable QStringList m_cachedMounts;
    mutable qint64 m_lastMountCheckMs = 0;
    QFileSystemWatcher* m_watcher = nullptr;
};
