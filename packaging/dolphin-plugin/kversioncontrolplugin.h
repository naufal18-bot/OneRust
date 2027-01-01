#pragma once

#include <QList>
#include <QObject>
#include <QString>

class QAction;

// Minimal binary-compatible declarations matching KDE Frameworks / Dolphin 23.08.5
// (`libdolphinvcs.so.5` and `libKF5KIOCore.so.5`). Only `KFileItem::localPath()` is
// called on const references passed from Dolphin; `KFileItemList` is never constructed
// or destroyed directly here.
class KFileItem {
public:
    QString localPath() const;
};

class KFileItemList;

class KVersionControlPlugin : public QObject {
    Q_OBJECT
public:
    enum ItemVersion {
        UnversionedVersion = 0,
        NormalVersion = 1,
        UpdateRequiredVersion = 2,
        LocallyModifiedVersion = 3,
        AddedVersion = 4,
        RemovedVersion = 5,
        ConflictingVersion = 6,
        LocallyModifiedUnstagedVersion = 7
    };

    explicit KVersionControlPlugin(QObject* parent = nullptr);
    ~KVersionControlPlugin() override;

    virtual QString fileName() const = 0;
    virtual QString localRepositoryRoot(const QString& directory) const;
    virtual bool beginRetrieval(const QString& directory) = 0;
    virtual void endRetrieval() = 0;
    virtual ItemVersion itemVersion(const KFileItem& item) const = 0;
    virtual QList<QAction*> versionControlActions(const KFileItemList& items) const = 0;
    virtual QList<QAction*> outOfVersionControlActions(const KFileItemList& items) const = 0;

Q_SIGNALS:
    void itemVersionsChanged();
    void infoMessage(const QString& msg);
    void errorMessage(const QString& msg);
    void operationCompletedMessage(const QString& msg);
};
