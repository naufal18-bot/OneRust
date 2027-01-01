//! Clean-room Microsoft Graph API v1.0, OAuth2, and QuickXorHash client.

pub mod auth;
pub mod client;
pub mod drive;
pub mod error;
pub mod model;
pub mod quickxorhash;
pub mod rate_limit;
pub mod upload;

pub use auth::{AuthConfig, TokenManager, TokenSet};
pub use client::{ByteStream, DEFAULT_GRAPH_BASE_URL, GraphClient, GraphHttpClient};
pub use drive::DeltaPage;
pub use error::GraphError;
pub use model::{
    DeletedFacet, Drive, DriveItem, DriveItemParent, DriveQuota, FileFacet, FolderFacet, Hashes,
    UploadSessionResponse, User,
};
pub use quickxorhash::{QuickXorHasher, QuickXorPartial, quick_xor_hash_bytes};
pub use rate_limit::HostRateLimiter;
pub use upload::UploadTarget;
