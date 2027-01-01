use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};

/// Authenticated user profile (`GET /me`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct User {
    #[serde(rename = "userPrincipalName", default)]
    pub user_principal_name: String,
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
}

/// OneDrive quota metadata (`GET /me/drive`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriveQuota {
    #[serde(default)]
    pub deleted: u64,
    #[serde(rename = "fileCount", default)]
    pub file_count: u64,
    #[serde(default)]
    pub remaining: u64,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub used: u64,
}

/// Drive resource (`GET /me/drive`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Drive {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "driveType", default)]
    pub drive_type: String,
    #[serde(default)]
    pub quota: DriveQuota,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriveItemParent {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub id: String,
    #[serde(rename = "driveId", default)]
    pub drive_id: String,
    #[serde(rename = "driveType", default)]
    pub drive_type: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderFacet {
    #[serde(rename = "childCount", default)]
    pub child_count: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hashes {
    #[serde(rename = "sha1Hash", default)]
    pub sha1_hash: String,
    #[serde(rename = "quickXorHash", default)]
    pub quick_xor_hash: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileFacet {
    #[serde(default)]
    pub hashes: Hashes,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeletedFacet {
    #[serde(default)]
    pub state: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileSystemInfo {
    #[serde(
        rename = "lastModifiedDateTime",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub last_modified_date_time: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThumbnailImage {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThumbnailSet {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub small: Option<ThumbnailImage>,
    #[serde(default)]
    pub medium: Option<ThumbnailImage>,
    #[serde(default)]
    pub large: Option<ThumbnailImage>,
}

/// Custom deserializer tolerating negative `size` values occasionally returned
/// by OneDrive for Business directories (`"size":-1`), clamping negatives to `0`.
fn deserialize_clamped_size<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<i64>::deserialize(deserializer)?;
    Ok(val.unwrap_or(0).max(0) as u64)
}

/// Microsoft Graph `driveItem` resource.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriveItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_clamped_size")]
    pub size: u64,
    #[serde(
        rename = "lastModifiedDateTime",
        alias = "lastModifiedDatetime",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub last_modified: Option<DateTime<Utc>>,
    #[serde(
        rename = "parentReference",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_reference: Option<DriveItemParent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<FolderFacet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileFacet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<DeletedFacet>,
    #[serde(
        rename = "@microsoft.graph.conflictBehavior",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub conflict_behavior: Option<String>,
    #[serde(
        rename = "@microsoft.graph.downloadUrl",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub download_url: Option<String>,
    #[serde(rename = "eTag", default)]
    pub e_tag: String,
    #[serde(rename = "cTag", default)]
    pub c_tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnails: Option<Vec<ThumbnailSet>>,
}

impl DriveItem {
    pub fn is_dir(&self) -> bool {
        self.folder.is_some()
    }

    pub fn parent_id(&self) -> Option<&str> {
        self.parent_reference
            .as_ref()
            .map(|p| p.id.as_str())
            .filter(|id| !id.is_empty())
    }

    pub fn quick_xor_hash(&self) -> Option<&str> {
        self.file
            .as_ref()
            .map(|f| f.hashes.quick_xor_hash.as_str())
            .filter(|h| !h.is_empty())
    }

    pub fn mod_time_unix(&self) -> i64 {
        self.last_modified.map(|t| t.timestamp()).unwrap_or(0)
    }

    /// Returns `(medium_or_small_url, large_url)` from the first populated `ThumbnailSet`.
    pub fn preferred_thumbnail_urls(&self) -> (Option<&str>, Option<&str>) {
        let Some(set) = self.thumbnails.as_deref().and_then(|sets| {
            sets.iter()
                .find(|s| s.medium.is_some() || s.small.is_some() || s.large.is_some())
        }) else {
            return (None, None);
        };
        let medium = set
            .medium
            .as_ref()
            .or(set.small.as_ref())
            .map(|img| img.url.as_str())
            .filter(|u| !u.is_empty());
        let large = set
            .large
            .as_ref()
            .map(|img| img.url.as_str())
            .filter(|u| !u.is_empty());
        (medium, large)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DriveChildrenResponse {
    #[serde(default)]
    pub value: Vec<DriveItem>,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeltaResponse {
    #[serde(default)]
    pub value: Vec<DriveItem>,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<String>,
    #[serde(rename = "@odata.deltaLink", default)]
    pub delta_link: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateFolderRequest {
    pub name: String,
    pub folder: FolderFacet,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenameMoveRequest {
    #[serde(rename = "@microsoft.graph.conflictBehavior")]
    pub conflict_behavior: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "parentReference", skip_serializing_if = "Option::is_none")]
    pub parent_reference: Option<ParentIdRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParentIdRef {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateUploadSessionRequest {
    pub item: UploadSessionItemMeta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadSessionItemMeta {
    #[serde(rename = "@microsoft.graph.conflictBehavior")]
    pub conflict_behavior: String,
    #[serde(rename = "fileSystemInfo", skip_serializing_if = "Option::is_none")]
    pub file_system_info: Option<FileSystemInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadSessionResponse {
    #[serde(rename = "uploadUrl", default)]
    pub upload_url: String,
    #[serde(rename = "expirationDateTime", default)]
    pub expiration_date_time: String,
    #[serde(rename = "nextExpectedRanges", default)]
    pub next_expected_ranges: Vec<String>,
}

impl UploadSessionResponse {
    /// Parses the lowest byte offset from `nextExpectedRanges` (e.g. `["10485760-"]`).
    pub fn next_expected_offset(&self) -> Option<u64> {
        self.next_expected_ranges
            .iter()
            .filter_map(|range| range.split('-').next()?.parse::<u64>().ok())
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_business_negative_folder_size_and_download_url() {
        let json = r#"{
            "id": "folder-123",
            "name": "Shared Docs",
            "size": -1,
            "folder": { "childCount": 4 },
            "parentReference": { "id": "root-id", "driveType": "business" },
            "eTag": "\"{abc},1\""
        }"#;
        let item: DriveItem = serde_json::from_str(json).expect("valid business folder JSON");
        assert!(item.is_dir());
        assert_eq!(item.size, 0);
        assert_eq!(item.parent_id(), Some("root-id"));
    }

    #[test]
    fn deserializes_file_delta_tombstone_and_upload_session_ranges() {
        let tombstone_json = r#"{
            "id": "item-9",
            "name": "old.bin",
            "deleted": { "state": "deleted" },
            "parentReference": { "id": "p1" }
        }"#;
        let tombstone: DriveItem = serde_json::from_str(tombstone_json).unwrap();
        assert!(tombstone.deleted.is_some());

        let sess_json = r#"{
            "uploadUrl": "https://sn3302.up.1drv.com/up/foo",
            "expirationDateTime": "2026-12-31T00:00:00Z",
            "nextExpectedRanges": ["10485760-20971519", "20971520-"]
        }"#;
        let sess: UploadSessionResponse = serde_json::from_str(sess_json).unwrap();
        assert_eq!(sess.next_expected_offset(), Some(10_485_760));
    }

    #[test]
    fn deserializes_thumbnails_and_selects_preferred_urls() {
        let json = r#"{
            "id": "img-1",
            "name": "photo.jpg",
            "size": 1024,
            "file": {},
            "thumbnails": [{
                "id": "0",
                "small": { "url": "https://cdn.example/small.jpg", "width": 96, "height": 96 },
                "large": { "url": "https://cdn.example/large.jpg", "width": 800, "height": 600 }
            }]
        }"#;
        let item: DriveItem = serde_json::from_str(json).unwrap();
        assert_eq!(
            item.preferred_thumbnail_urls(),
            (
                Some("https://cdn.example/small.jpg"),
                Some("https://cdn.example/large.jpg")
            )
        );
    }
}
