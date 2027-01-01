use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method};

use crate::client::{ByteStream, GraphClient, GraphHttpClient};
use crate::error::GraphError;
use crate::model::{
    CreateFolderRequest, DeltaResponse, Drive, DriveChildrenResponse, DriveItem, FolderFacet,
    ParentIdRef, RenameMoveRequest, User,
};

#[derive(Debug, Clone)]
pub struct DeltaPage {
    pub items: Vec<DriveItem>,
    pub next_link: Option<String>,
    pub delta_link: Option<String>,
}

impl GraphClient {
    pub async fn get_me(&self) -> Result<User, GraphError> {
        let raw = self
            .inner
            .request_bytes(Method::GET, "/me", HeaderMap::new(), None)
            .await?;
        serde_json::from_slice(&raw).map_err(|e| GraphError::InvalidPayload(e.to_string()))
    }

    pub async fn get_drive(&self) -> Result<Drive, GraphError> {
        let raw = self
            .inner
            .request_bytes(Method::GET, "/me/drive", HeaderMap::new(), None)
            .await?;
        serde_json::from_slice(&raw).map_err(|e| GraphError::InvalidPayload(e.to_string()))
    }

    pub async fn get_root(&self) -> Result<DriveItem, GraphError> {
        self.get_item_at("/me/drive/root").await
    }

    pub async fn get_item(&self, item_id: &str) -> Result<DriveItem, GraphError> {
        let path = if item_id.eq_ignore_ascii_case("root") {
            "/me/drive/root".to_string()
        } else {
            format!("/me/drive/items/{item_id}")
        };
        self.get_item_at(&path).await
    }

    pub async fn get_item_by_path(&self, remote_path: &str) -> Result<DriveItem, GraphError> {
        let trimmed = remote_path.trim_matches('/');
        let path = if trimmed.is_empty() {
            "/me/drive/root".to_string()
        } else {
            format!("/me/drive/root:/{trimmed}")
        };
        self.get_item_at(&path).await
    }

    pub async fn get_child_by_name(
        &self,
        parent_id: &str,
        name: &str,
    ) -> Result<DriveItem, GraphError> {
        let encoded_name = url_path_escape(name);
        let path = format!("/me/drive/items/{parent_id}:/{encoded_name}");
        self.get_item_at(&path).await
    }

    async fn get_item_at(&self, path: &str) -> Result<DriveItem, GraphError> {
        let raw = self
            .inner
            .request_bytes(Method::GET, path, HeaderMap::new(), None)
            .await?;
        let item: DriveItem = serde_json::from_slice(&raw)
            .map_err(|e| GraphError::InvalidPayload(format!("DriveItem decode failed: {e}")))?;
        if let Some(ref dl) = item.download_url {
            self.inner.cache_download_url(&item.id, dl).await;
        }
        Ok(item)
    }

    /// Lists all children of `parent_id`, following `@odata.nextLink` pages and requesting
    /// lightweight thumbnail metadata (`medium`, `large`) with automatic 400 fallback.
    pub async fn list_children(&self, parent_id: &str) -> Result<Vec<DriveItem>, GraphError> {
        let base = if parent_id.eq_ignore_ascii_case("root") {
            "/me/drive/root/children".to_string()
        } else {
            format!("/me/drive/items/{parent_id}/children")
        };
        let initial_with_thumbs = format!("{base}?expand=thumbnails($select=medium,large)");
        match self.list_children_url(&initial_with_thumbs).await {
            Ok(items) => Ok(items),
            Err(GraphError::ClientError { status: 400, .. }) => self.list_children_url(&base).await,
            Err(e) => Err(e),
        }
    }

    async fn list_children_url(&self, start_url: &str) -> Result<Vec<DriveItem>, GraphError> {
        let mut next = Some(start_url.to_string());
        let mut all = Vec::new();
        while let Some(url) = next {
            let raw = self
                .inner
                .request_bytes(Method::GET, &url, HeaderMap::new(), None)
                .await?;
            let page: DriveChildrenResponse = serde_json::from_slice(&raw)
                .map_err(|e| GraphError::InvalidPayload(format!("children decode failed: {e}")))?;
            for item in &page.value {
                if let Some(ref dl) = item.download_url {
                    self.inner.cache_download_url(&item.id, dl).await;
                }
            }
            all.extend(page.value);
            next = page.next_link;
        }
        Ok(all)
    }

    /// Downloads a cloud thumbnail payload from a pre-signed OneDrive CDN URL.
    pub async fn fetch_thumbnail_bytes(&self, url: &str) -> Result<Bytes, GraphError> {
        self.inner.get_public_bytes(url).await
    }

    /// Streams `[start..=end]` bytes for `item_id`, preferring cached `@microsoft.graph.downloadUrl`
    /// and falling back to `/me/drive/items/{id}/content` on miss/expiry.
    pub async fn download_range(
        &self,
        item_id: &str,
        start: u64,
        end: u64,
    ) -> Result<ByteStream, GraphError> {
        if let Some(dl_url) = self.inner.cached_download_url(item_id).await {
            match self
                .inner
                .get_range_stream(&dl_url, Some((start, end)), false)
                .await
            {
                Ok(stream) => return Ok(stream),
                Err(GraphError::Unauthorized(_))
                | Err(GraphError::ClientError { status: 403 | 410, .. }) => {
                    self.inner.invalidate_download_url(item_id).await;
                }
                Err(e) => return Err(e),
            }
        }

        let path = format!("/me/drive/items/{item_id}/content");
        self.inner
            .get_range_stream(&path, Some((start, end)), true)
            .await
    }

    /// Creates a directory under `parent_id`.
    pub async fn mkdir(&self, parent_id: &str, name: &str) -> Result<DriveItem, GraphError> {
        let path = format!("/me/drive/items/{parent_id}/children");
        let payload = CreateFolderRequest {
            name: name.to_string(),
            folder: FolderFacet::default(),
        };
        let body = Bytes::from(
            serde_json::to_vec(&payload)
                .map_err(|e| GraphError::InvalidPayload(e.to_string()))?,
        );
        let raw = self
            .inner
            .request_bytes(Method::POST, &path, GraphHttpClient::json_headers(false), Some(body))
            .await?;
        serde_json::from_slice(&raw).map_err(|e| GraphError::InvalidPayload(e.to_string()))
    }

    /// Renames and/or moves an item to a new parent.
    pub async fn rename_move(
        &self,
        item_id: &str,
        new_parent_id: Option<&str>,
        new_name: Option<&str>,
    ) -> Result<DriveItem, GraphError> {
        let path = format!("/me/drive/items/{item_id}");
        let payload = RenameMoveRequest {
            conflict_behavior: "replace".to_string(),
            name: new_name.map(|s| s.to_string()),
            parent_reference: new_parent_id.map(|id| ParentIdRef { id: id.to_string() }),
        };
        let body = Bytes::from(
            serde_json::to_vec(&payload)
                .map_err(|e| GraphError::InvalidPayload(e.to_string()))?,
        );
        let raw = self
            .inner
            .request_bytes(
                Method::PATCH,
                &path,
                GraphHttpClient::json_headers(true),
                Some(body),
            )
            .await?;
        if raw.is_empty() {
            return Ok(DriveItem {
                id: item_id.to_string(),
                ..Default::default()
            });
        }
        serde_json::from_slice(&raw).map_err(|e| GraphError::InvalidPayload(e.to_string()))
    }

    /// Deletes an item on OneDrive (moves to online recycle bin).
    pub async fn delete_item(&self, item_id: &str) -> Result<(), GraphError> {
        let path = format!("/me/drive/items/{item_id}");
        let _ = self
            .inner
            .request_bytes(Method::DELETE, &path, HeaderMap::new(), None)
            .await?;
        self.inner.invalidate_download_url(item_id).await;
        Ok(())
    }

    /// Fetches a single delta page from `cursor_or_link` (or `/me/drive/root/delta` when `None`).
    pub async fn fetch_delta_page(&self, cursor_or_link: Option<&str>) -> Result<DeltaPage, GraphError> {
        let target = cursor_or_link.unwrap_or("/me/drive/root/delta");
        let raw = self
            .inner
            .request_bytes(Method::GET, target, HeaderMap::new(), None)
            .await?;
        let resp: DeltaResponse = serde_json::from_slice(&raw)
            .map_err(|e| GraphError::InvalidPayload(format!("delta decode failed: {e}")))?;
        for item in &resp.value {
            if let Some(ref dl) = item.download_url {
                self.inner.cache_download_url(&item.id, dl).await;
            }
        }
        Ok(DeltaPage {
            items: resp.value,
            next_link: resp.next_link,
            delta_link: resp.delta_link,
        })
    }

    /// Uploads a raw small file directly to `/me/drive/root:{path}:/content` (e.g. `.xdg-volume-info`).
    pub async fn put_root_path_content(
        &self,
        remote_path: &str,
        content: Bytes,
    ) -> Result<DriveItem, GraphError> {
        let trimmed = remote_path.trim_start_matches('/');
        let path = format!("/me/drive/root:/{trimmed}:/content");
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain"),
        );
        let raw = self
            .inner
            .request_bytes(Method::PUT, &path, headers, Some(content))
            .await?;
        serde_json::from_slice(&raw).map_err(|e| GraphError::InvalidPayload(e.to_string()))
    }
}

pub(crate) fn url_path_escape(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
