use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::Stream;
use http::{HeaderMap, HeaderValue, Method, StatusCode};

use crate::client::{GraphClient, GraphHttpClient};
use crate::drive::url_path_escape;
use crate::error::GraphError;
use crate::model::{
    CreateUploadSessionRequest, DriveItem, FileSystemInfo, UploadSessionItemMeta,
    UploadSessionResponse,
};

#[derive(Debug, Clone)]
pub enum UploadTarget<'a> {
    ExistingItem { item_id: &'a str },
    NewChild { parent_id: &'a str, name: &'a str },
}

impl GraphClient {
    /// Streams a small file (`< 4 MiB`) via a single `PUT .../content`.
    pub async fn upload_small_stream<S>(
        &self,
        target: UploadTarget<'_>,
        size: u64,
        stream: S,
    ) -> Result<DriveItem, GraphError>
    where
        S: Stream<Item = Result<Bytes, std::io::Error>> + Send + Sync + 'static,
    {
        let path = match target {
            UploadTarget::ExistingItem { item_id } => format!("/me/drive/items/{item_id}/content"),
            UploadTarget::NewChild { parent_id, name } => {
                let escaped = url_path_escape(name);
                format!("/me/drive/items/{parent_id}:/{escaped}:/content")
            }
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain"),
        );
        headers.insert(
            http::header::CONTENT_LENGTH,
            HeaderValue::from_str(&size.to_string())
                .map_err(|e| GraphError::InvalidPayload(e.to_string()))?,
        );

        let (_, body) = self
            .inner
            .put_stream(&path, headers, stream, true)
            .await?;
        serde_json::from_slice(&body)
            .map_err(|e| GraphError::InvalidPayload(format!("upload_small decode: {e}")))
    }

    /// Creates a resumable Microsoft Graph upload session (`>= 4 MiB`).
    pub async fn create_upload_session(
        &self,
        target: UploadTarget<'_>,
        last_modified: Option<DateTime<Utc>>,
    ) -> Result<UploadSessionResponse, GraphError> {
        let path = match target {
            UploadTarget::ExistingItem { item_id } => {
                format!("/me/drive/items/{item_id}/createUploadSession")
            }
            UploadTarget::NewChild { parent_id, name } => {
                let escaped = url_path_escape(name);
                format!("/me/drive/items/{parent_id}:/{escaped}:/createUploadSession")
            }
        };
        let payload = CreateUploadSessionRequest {
            item: UploadSessionItemMeta {
                conflict_behavior: "replace".to_string(),
                file_system_info: last_modified.map(|dt| FileSystemInfo {
                    last_modified_date_time: Some(dt),
                }),
            },
        };
        let body = Bytes::from(
            serde_json::to_vec(&payload)
                .map_err(|e| GraphError::InvalidPayload(e.to_string()))?,
        );
        let raw = self
            .inner
            .request_bytes(
                Method::POST,
                &path,
                GraphHttpClient::json_headers(false),
                Some(body),
            )
            .await?;
        serde_json::from_slice(&raw)
            .map_err(|e| GraphError::InvalidPayload(format!("createUploadSession decode: {e}")))
    }

    /// Uploads a single chunk (`start..=end`) to a pre-authenticated `uploadUrl` without `Authorization`.
    /// Returns `Ok(None)` on intermediate `202 Accepted` or `Ok(Some(DriveItem))` on completion.
    pub async fn upload_chunk<S>(
        &self,
        upload_url: &str,
        start: u64,
        end: u64,
        total_size: u64,
        stream: S,
    ) -> Result<Option<DriveItem>, GraphError>
    where
        S: Stream<Item = Result<Bytes, std::io::Error>> + Send + Sync + 'static,
    {
        let chunk_len = end - start + 1;
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_LENGTH,
            HeaderValue::from_str(&chunk_len.to_string())
                .map_err(|e| GraphError::InvalidPayload(e.to_string()))?,
        );
        headers.insert(
            http::header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{total_size}"))
                .map_err(|e| GraphError::InvalidPayload(e.to_string()))?,
        );

        let (status, body) = self
            .inner
            .put_stream(upload_url, headers, stream, false)
            .await?;

        if status == StatusCode::ACCEPTED {
            return Ok(None);
        }
        if body.is_empty() {
            return Ok(None);
        }
        let item: DriveItem = serde_json::from_slice(&body)
            .map_err(|e| GraphError::InvalidPayload(format!("final chunk decode: {e}")))?;
        Ok(Some(item))
    }

    /// Queries an active `uploadUrl` to recover `nextExpectedRanges` after interruption.
    pub async fn query_upload_session(
        &self,
        upload_url: &str,
    ) -> Result<UploadSessionResponse, GraphError> {
        let raw = self
            .inner
            .request_bytes(Method::GET, upload_url, HeaderMap::new(), None)
            .await?;
        serde_json::from_slice(&raw)
            .map_err(|e| GraphError::InvalidPayload(format!("queryUploadSession decode: {e}")))
    }

    /// Cancels an upload session directly on its pre-authenticated `uploadUrl`.
    pub async fn cancel_upload_session(&self, upload_url: &str) -> Result<(), GraphError> {
        let _ = self
            .inner
            .request_bytes(Method::DELETE, upload_url, HeaderMap::new(), None)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::stream;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn chunked_upload_and_resume_query_work_end_to_end() {
        let srv = MockServer::start().await;
        let upload_url = format!("{}/upload/session-1", srv.uri());

        Mock::given(method("POST"))
            .and(path("/me/drive/items/parent-1:/big.bin:/createUploadSession"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploadUrl": upload_url,
                "expirationDateTime": "2026-12-31T23:59:59Z",
                "nextExpectedRanges": ["0-"]
            })))
            .mount(&srv)
            .await;

        Mock::given(method("PUT"))
            .and(path("/upload/session-1"))
            .and(header("content-range", "bytes 0-3/8"))
            .respond_with(ResponseTemplate::new(202).set_body_json(serde_json::json!({
                "nextExpectedRanges": ["4-7"]
            })))
            .mount(&srv)
            .await;

        Mock::given(method("GET"))
            .and(path("/upload/session-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploadUrl": upload_url,
                "expirationDateTime": "2026-12-31T23:59:59Z",
                "nextExpectedRanges": ["4-7"]
            })))
            .mount(&srv)
            .await;

        Mock::given(method("PUT"))
            .and(path("/upload/session-1"))
            .and(header("content-range", "bytes 4-7/8"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": "remote-big-1",
                "name": "big.bin",
                "size": 8
            })))
            .mount(&srv)
            .await;

        let client = GraphClient::new(None, srv.uri()).unwrap();
        let sess = client
            .create_upload_session(
                UploadTarget::NewChild {
                    parent_id: "parent-1",
                    name: "big.bin",
                },
                None,
            )
            .await
            .unwrap();

        let first = client
            .upload_chunk(
                &sess.upload_url,
                0,
                3,
                8,
                stream::iter(vec![Ok(Bytes::from_static(b"abcd"))]),
            )
            .await
            .unwrap();
        assert!(first.is_none());

        let resumed = client.query_upload_session(&sess.upload_url).await.unwrap();
        assert_eq!(resumed.next_expected_offset(), Some(4));

        let final_item = client
            .upload_chunk(
                &sess.upload_url,
                4,
                7,
                8,
                stream::iter(vec![Ok(Bytes::from_static(b"efgh"))]),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(final_item.id, "remote-big-1");
    }
}
