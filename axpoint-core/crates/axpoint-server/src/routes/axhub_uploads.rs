//! Streaming single-request and multi-part chunked upload handlers for `AxHub`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axpoint_domain::AppError;
use axpoint_domain::axhub::{
    CompleteChunkedUploadRequest, EnqueueUploadResponse, InitChunkedUploadRequest,
    InitChunkedUploadResponse, NewUploadInput, UnifiedParseResponse, UploadChunkPartResponse,
    UploadRecord,
};
use axpoint_domain::enums::{JobKind, Permission};
use axpoint_domain::platform::NewJob;
use axpoint_domain::ports::{DatasetRepository as _, JobQueuePort as _};
use axpoint_security::AuthPrincipal;
use axum::body::Body;
use axum::extract::{Multipart, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures::StreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;

use super::axhub::sanitize_dataset_prefix;
use crate::state::{ApiJson, ApiPath, AppState, HttpError};

const DEFAULT_CHUNK_SIZE_BYTES: u64 = 16 * 1024 * 1024;
const MIN_CHUNK_SIZE_BYTES: u64 = 1024 * 1024;
const MAX_CHUNK_SIZE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CHUNK_PARTS: u32 = 10_000;
const LARGE_UPLOAD_KNOWLEDGE_OFF_BYTES: u64 = 50 * 1024 * 1024;
const STREAM_COPY_BUF_SIZE: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChunkedUploadMeta {
    upload_id: Uuid,
    filename: String,
    to_knowledge: bool,
    to_datasets: bool,
    dataset_prefix: Option<String>,
    options: BTreeMap<String, String>,
    created_by: Uuid,
}

struct StreamedMultipartUpload {
    upload_id: Uuid,
    file_name: String,
    temp_path: PathBuf,
    upload_dir: PathBuf,
    sha256: String,
    size_bytes: u64,
    to_knowledge: Option<bool>,
    to_datasets: bool,
    dataset_prefix: Option<String>,
    options: BTreeMap<String, String>,
}

struct ParsedPreviewMultipart {
    file_name: String,
    raw_bytes: Vec<u8>,
    options: BTreeMap<String, String>,
}

struct FinalizeUploadSpec {
    upload_id: Uuid,
    filename: String,
    sha256: String,
    size_bytes: u64,
    temp_path: PathBuf,
    upload_dir: PathBuf,
    to_knowledge: bool,
    to_datasets: bool,
    dataset_prefix: Option<String>,
    options: BTreeMap<String, String>,
}

fn parse_bool_field(raw: &str, default_val: bool) -> bool {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => true,
        "false" | "0" | "no" => false,
        _ => default_val,
    }
}

fn clean_client_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    if base.is_empty() {
        String::from("upload.bin")
    } else {
        base.to_owned()
    }
}

fn is_structured_data_filename(filename: &str) -> bool {
    let lower = filename.to_ascii_lowercase();
    [".csv", ".tsv", ".json", ".jsonl", ".ndjson", ".parquet"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn filter_parse_options(raw: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (key, val) in raw {
        let trimmed = val.trim();
        if trimmed.is_empty() {
            continue;
        }
        if matches!(
            key.as_str(),
            "log_format"
                | "json_explode"
                | "ocr"
                | "parser_engine"
                | "record_tag"
                | "split_by"
                | "parse_nested_json"
        ) {
            out.insert(key.clone(), trimmed.to_owned());
        }
    }
    out
}

fn session_dir_for(data_root: &Path, tenant_id: &str, session_id: Uuid) -> PathBuf {
    data_root
        .join("tenants")
        .join(tenant_id)
        .join("uploads")
        .join(".sessions")
        .join(session_id.to_string())
}

fn upload_dir_for(data_root: &Path, tenant_id: &str, upload_id: Uuid) -> PathBuf {
    data_root
        .join("tenants")
        .join(tenant_id)
        .join("uploads")
        .join(upload_id.to_string())
}

fn part_file_path(session_dir: &Path, part_number: u32) -> PathBuf {
    session_dir.join(format!("part_{part_number:06}.bin"))
}

async fn remove_dir_best_effort(path: &Path) {
    if let Err(err) = tokio::fs::remove_dir_all(path).await
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), error = %err, "cleanup upload dir failed");
    }
}

async fn remove_file_best_effort(path: &Path) {
    if let Err(err) = tokio::fs::remove_file(path).await
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), error = %err, "cleanup temp upload file failed");
    }
}

async fn stream_multipart_to_disk(
    data_root: &Path,
    tenant_id: &str,
    mut multipart: Multipart,
) -> Result<StreamedMultipartUpload, HttpError> {
    let upload_id = Uuid::new_v4();
    let upload_dir = upload_dir_for(data_root, tenant_id, upload_id);
    let temp_path = upload_dir.join(".incoming");
    let mut file_name = String::from("upload.bin");
    let mut to_knowledge: Option<bool> = None;
    let mut to_datasets = true;
    let mut dataset_prefix: Option<String> = None;
    let mut options: BTreeMap<String, String> = BTreeMap::new();
    let mut streamed_sha256: Option<String> = None;
    let mut size_bytes: u64 = 0;

    while let Some(mut field) = multipart.next_field().await.map_err(|err| {
        HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            format!("multipart error: {err}"),
        ))
    })? {
        let name = field.name().unwrap_or_default().to_owned();
        if name == "tenant_id" {
            remove_dir_best_effort(&upload_dir).await;
            return Err(HttpError(AppError::bad(
                "INVALID_ARGUMENT",
                "tenant_id parameter is forbidden",
            )));
        }
        if name == "file" {
            if let Some(orig) = field.file_name() {
                file_name = clean_client_filename(orig);
            }
            let (digest, written) =
                write_multipart_field_to_file(&upload_dir, &temp_path, &mut field)
                    .await
                    .map_err(HttpError)?;
            streamed_sha256 = Some(digest);
            size_bytes = written;
            continue;
        }
        let text_val = field.text().await.map_err(|err| {
            HttpError(AppError::bad(
                "INVALID_ARGUMENT",
                format!("invalid field '{name}': {err}"),
            ))
        })?;
        match name.as_str() {
            "to_knowledge" => to_knowledge = Some(parse_bool_field(&text_val, true)),
            "to_datasets" => to_datasets = parse_bool_field(&text_val, true),
            "dataset_prefix" => {
                let trimmed = text_val.trim();
                if !trimmed.is_empty() {
                    dataset_prefix = Some(sanitize_dataset_prefix(trimmed));
                }
            }
            "log_format" | "json_explode" | "ocr" | "parser_engine" | "record_tag" | "split_by"
            | "parse_nested_json"
                if !text_val.trim().is_empty() =>
            {
                options.insert(name, text_val.trim().to_owned());
            }
            _ => {}
        }
    }

    let Some(sha256) = streamed_sha256 else {
        remove_dir_best_effort(&upload_dir).await;
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "missing 'file' field",
        )));
    };
    if size_bytes == 0 {
        remove_dir_best_effort(&upload_dir).await;
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "uploaded file cannot be empty",
        )));
    }

    Ok(StreamedMultipartUpload {
        upload_id,
        file_name,
        temp_path,
        upload_dir,
        sha256,
        size_bytes,
        to_knowledge,
        to_datasets,
        dataset_prefix,
        options,
    })
}

async fn write_multipart_field_to_file(
    upload_dir: &Path,
    temp_path: &Path,
    field: &mut axum::extract::multipart::Field<'_>,
) -> Result<(String, u64), AppError> {
    tokio::fs::create_dir_all(upload_dir)
        .await
        .map_err(|err| AppError::Config(format!("failed to create upload directory: {err}")))?;
    let mut file = tokio::fs::File::create(temp_path)
        .await
        .map_err(|err| AppError::Config(format!("failed to create upload temp file: {err}")))?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;

    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|err| AppError::bad("INVALID_ARGUMENT", format!("read file failed: {err}")))?
    {
        if chunk.is_empty() {
            continue;
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|err| AppError::Config(format!("failed to write upload chunk: {err}")))?;
        let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        total = total.saturating_add(chunk_len);
    }

    file.flush()
        .await
        .map_err(|err| AppError::Config(format!("failed to flush upload file: {err}")))?;
    Ok((hex::encode(hasher.finalize()), total))
}

async fn finalize_persisted_upload(
    state: &AppState,
    principal: &AuthPrincipal,
    spec: FinalizeUploadSpec,
) -> Result<(StatusCode, Json<EnqueueUploadResponse>), HttpError> {
    if let Some(existing) = state
        .store
        .find_committed_upload_by_sha(&principal.tenant_id, &spec.sha256)
        .await?
    {
        remove_dir_best_effort(&spec.upload_dir).await;
        return Ok((
            StatusCode::OK,
            Json(EnqueueUploadResponse {
                upload_id: existing.id,
                job_id: None,
                deduplicated: true,
            }),
        ));
    }

    let blob_path = spec.upload_dir.join(&spec.sha256);
    tokio::fs::rename(&spec.temp_path, &blob_path)
        .await
        .map_err(|err| {
            HttpError(AppError::Config(format!(
                "failed to finalize upload blob: {err}"
            )))
        })?;

    let size_i64 = i64::try_from(spec.size_bytes).unwrap_or(i64::MAX);
    state
        .store
        .create_upload(
            &principal.tenant_id,
            NewUploadInput {
                id: spec.upload_id,
                created_by: Some(principal.user_id),
                filename: spec.filename.clone(),
                sha256: spec.sha256.clone(),
                size_bytes: size_i64,
            },
        )
        .await?;

    let prefix = spec
        .dataset_prefix
        .unwrap_or_else(|| sanitize_dataset_prefix(&spec.filename));
    let job_id = state
        .store
        .enqueue(
            &principal.tenant_id,
            NewJob::new(
                JobKind::ParseFile,
                serde_json::json!({
                    "upload_id": spec.upload_id,
                    "filename": spec.filename,
                    "sha256": spec.sha256,
                    "to_knowledge": spec.to_knowledge,
                    "to_datasets": spec.to_datasets,
                    "dataset_prefix": prefix,
                    "options": spec.options,
                    "owner_user_id": principal.user_id,
                }),
            )
            .with_idempotency_key(format!("upload:{}", spec.upload_id)),
        )
        .await?;

    Ok((
        StatusCode::ACCEPTED,
        Json(EnqueueUploadResponse {
            upload_id: spec.upload_id,
            job_id: Some(job_id),
            deduplicated: false,
        }),
    ))
}

/// Registers streaming and chunked upload routes under `/api/axhub/uploads*`.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/axhub/uploads", post(upload_file_handler))
        .route("/axhub/uploads/init", post(init_chunked_upload_handler))
        .route(
            "/axhub/uploads/sessions/{session_id}/parts/{part_number}",
            put(upload_chunk_part_handler),
        )
        .route(
            "/axhub/uploads/sessions/{session_id}/complete",
            post(complete_chunked_upload_handler),
        )
        .route(
            "/axhub/uploads/sessions/{session_id}",
            delete(abort_chunked_upload_handler),
        )
        .route("/axhub/uploads/preview", post(preview_upload_handler))
        .route("/axhub/uploads/{id}", get(get_upload_handler))
}

/// Streaming single-request file upload (`POST /api/axhub/uploads`).
pub(crate) async fn upload_file_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    multipart: Multipart,
) -> Result<(StatusCode, Json<EnqueueUploadResponse>), HttpError> {
    principal.require(Permission::DataSync)?;
    let streamed =
        stream_multipart_to_disk(&state.data_root, &principal.tenant_id, multipart).await?;
    let to_knowledge = streamed
        .to_knowledge
        .unwrap_or(streamed.size_bytes < LARGE_UPLOAD_KNOWLEDGE_OFF_BYTES);

    finalize_persisted_upload(
        &state,
        &principal,
        FinalizeUploadSpec {
            upload_id: streamed.upload_id,
            filename: streamed.file_name,
            sha256: streamed.sha256,
            size_bytes: streamed.size_bytes,
            temp_path: streamed.temp_path,
            upload_dir: streamed.upload_dir,
            to_knowledge,
            to_datasets: streamed.to_datasets,
            dataset_prefix: streamed.dataset_prefix,
            options: streamed.options,
        },
    )
    .await
}

/// Initializes a multi-part chunked upload session (`POST /api/axhub/uploads/init`).
pub(crate) async fn init_chunked_upload_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<InitChunkedUploadRequest>,
) -> Result<(StatusCode, Json<InitChunkedUploadResponse>), HttpError> {
    principal.require(Permission::DataSync)?;
    let filename = clean_client_filename(&req.filename);
    let chunk_size = req
        .chunk_size_bytes
        .unwrap_or(DEFAULT_CHUNK_SIZE_BYTES)
        .clamp(MIN_CHUNK_SIZE_BYTES, MAX_CHUNK_SIZE_BYTES);

    let session_id = Uuid::new_v4();
    let upload_id = Uuid::new_v4();
    let session_dir = session_dir_for(&state.data_root, &principal.tenant_id, session_id);
    tokio::fs::create_dir_all(&session_dir)
        .await
        .map_err(|err| {
            HttpError(AppError::Config(format!(
                "failed to create chunk session dir: {err}"
            )))
        })?;

    let default_knowledge = !is_structured_data_filename(&filename)
        && req.total_size_bytes.unwrap_or(0) < LARGE_UPLOAD_KNOWLEDGE_OFF_BYTES;
    let meta = ChunkedUploadMeta {
        upload_id,
        filename,
        to_knowledge: req.to_knowledge.unwrap_or(default_knowledge),
        to_datasets: req.to_datasets,
        dataset_prefix: req
            .dataset_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(sanitize_dataset_prefix),
        options: filter_parse_options(&req.options),
        created_by: principal.user_id,
    };

    let meta_bytes = serde_json::to_vec(&meta).map_err(|err| {
        HttpError(AppError::Config(format!(
            "failed to serialize upload session metadata: {err}"
        )))
    })?;
    tokio::fs::write(session_dir.join("meta.json"), meta_bytes)
        .await
        .map_err(|err| {
            HttpError(AppError::Config(format!(
                "failed to persist upload session metadata: {err}"
            )))
        })?;

    Ok((
        StatusCode::CREATED,
        Json(InitChunkedUploadResponse {
            session_id,
            upload_id,
            chunk_size_bytes: chunk_size,
        }),
    ))
}

/// Streams one numbered chunk part directly to disk (`PUT /api/axhub/uploads/sessions/{session_id}/parts/{part_number}`).
pub(crate) async fn upload_chunk_part_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath((session_id, part_number)): ApiPath<(Uuid, u32)>,
    body: Body,
) -> Result<Json<UploadChunkPartResponse>, HttpError> {
    principal.require(Permission::DataSync)?;
    if part_number == 0 || part_number > MAX_CHUNK_PARTS {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            format!("part_number must be in 1..={MAX_CHUNK_PARTS}"),
        )));
    }
    let session_dir = session_dir_for(&state.data_root, &principal.tenant_id, session_id);
    if !session_dir.join("meta.json").is_file() {
        return Err(HttpError(AppError::NotFound("UPLOAD_SESSION_NOT_FOUND")));
    }

    let tmp_part = session_dir.join(format!("part_{part_number:06}.tmp"));
    let final_part = part_file_path(&session_dir, part_number);
    let mut file = tokio::fs::File::create(&tmp_part).await.map_err(|err| {
        HttpError(AppError::Config(format!(
            "failed to create part file: {err}"
        )))
    })?;
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let mut stream = body.into_data_stream();

    while let Some(frame_res) = stream.next().await {
        let chunk = frame_res.map_err(|err| {
            HttpError(AppError::bad(
                "INVALID_ARGUMENT",
                format!("chunk body stream error: {err}"),
            ))
        })?;
        if chunk.is_empty() {
            continue;
        }
        let next_total = written.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
        if next_total > MAX_CHUNK_SIZE_BYTES {
            remove_file_best_effort(&tmp_part).await;
            return Err(HttpError(AppError::PayloadTooLarge("UPLOAD_TOO_LARGE")));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|err| {
            HttpError(AppError::Config(format!(
                "failed to write part file: {err}"
            )))
        })?;
        written = next_total;
    }

    if written == 0 {
        remove_file_best_effort(&tmp_part).await;
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "chunk part body cannot be empty",
        )));
    }
    file.flush().await.map_err(|err| {
        HttpError(AppError::Config(format!(
            "failed to flush part file: {err}"
        )))
    })?;
    tokio::fs::rename(&tmp_part, &final_part)
        .await
        .map_err(|err| {
            HttpError(AppError::Config(format!(
                "failed to commit part file: {err}"
            )))
        })?;

    Ok(Json(UploadChunkPartResponse {
        session_id,
        part_number,
        size_bytes: written,
        sha256: hex::encode(hasher.finalize()),
    }))
}

async fn assemble_parts_streaming(
    session_dir: &Path,
    total_parts: u32,
    upload_dir: &Path,
    dest_path: &Path,
) -> Result<(String, u64), AppError> {
    for part_no in 1..=total_parts {
        if !part_file_path(session_dir, part_no).is_file() {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("missing uploaded part {part_no} of {total_parts}"),
            ));
        }
    }

    tokio::fs::create_dir_all(upload_dir)
        .await
        .map_err(|err| AppError::Config(format!("failed to create upload dir: {err}")))?;
    let mut out_file = tokio::fs::File::create(dest_path).await.map_err(|err| {
        AppError::Config(format!("failed to create assembled upload file: {err}"))
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; STREAM_COPY_BUF_SIZE];
    let mut total_bytes: u64 = 0;

    for part_no in 1..=total_parts {
        let mut part_file = tokio::fs::File::open(part_file_path(session_dir, part_no))
            .await
            .map_err(|err| AppError::Config(format!("failed to open part {part_no}: {err}")))?;
        loop {
            let n = part_file
                .read(&mut buf)
                .await
                .map_err(|err| AppError::Config(format!("failed to read part {part_no}: {err}")))?;
            if n == 0 {
                break;
            }
            if let Some(slice) = buf.get(..n) {
                hasher.update(slice);
                out_file.write_all(slice).await.map_err(|err| {
                    AppError::Config(format!("failed to write assembled upload: {err}"))
                })?;
                total_bytes = total_bytes.saturating_add(u64::try_from(n).unwrap_or(0));
            }
        }
    }

    out_file
        .flush()
        .await
        .map_err(|err| AppError::Config(format!("failed to flush assembled upload: {err}")))?;
    Ok((hex::encode(hasher.finalize()), total_bytes))
}

/// Assembles all parts on disk and enqueues `JobKind::ParseFile` (`POST /api/axhub/uploads/sessions/{session_id}/complete`).
pub(crate) async fn complete_chunked_upload_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(session_id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<CompleteChunkedUploadRequest>,
) -> Result<(StatusCode, Json<EnqueueUploadResponse>), HttpError> {
    principal.require(Permission::DataSync)?;
    if req.total_parts == 0 || req.total_parts > MAX_CHUNK_PARTS {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            format!("total_parts must be in 1..={MAX_CHUNK_PARTS}"),
        )));
    }
    let session_dir = session_dir_for(&state.data_root, &principal.tenant_id, session_id);
    let meta_bytes = tokio::fs::read(session_dir.join("meta.json"))
        .await
        .map_err(|_| HttpError(AppError::NotFound("UPLOAD_SESSION_NOT_FOUND")))?;
    let meta: ChunkedUploadMeta = serde_json::from_slice(&meta_bytes).map_err(|err| {
        HttpError(AppError::Config(format!(
            "corrupted upload session metadata: {err}"
        )))
    })?;

    let upload_dir = upload_dir_for(&state.data_root, &principal.tenant_id, meta.upload_id);
    let temp_path = upload_dir.join(".assembling");
    let (sha256, total_bytes) =
        assemble_parts_streaming(&session_dir, req.total_parts, &upload_dir, &temp_path)
            .await
            .map_err(HttpError)?;
    remove_dir_best_effort(&session_dir).await;

    if total_bytes == 0 {
        remove_dir_best_effort(&upload_dir).await;
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "uploaded file cannot be empty",
        )));
    }

    finalize_persisted_upload(
        &state,
        &principal,
        FinalizeUploadSpec {
            upload_id: meta.upload_id,
            filename: meta.filename,
            sha256,
            size_bytes: total_bytes,
            temp_path,
            upload_dir,
            to_knowledge: meta.to_knowledge,
            to_datasets: meta.to_datasets,
            dataset_prefix: meta.dataset_prefix,
            options: meta.options,
        },
    )
    .await
}

/// Aborts and deletes an in-progress chunked upload session (`DELETE /api/axhub/uploads/sessions/{session_id}`).
pub(crate) async fn abort_chunked_upload_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(session_id): ApiPath<Uuid>,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::DataSync)?;
    let session_dir = session_dir_for(&state.data_root, &principal.tenant_id, session_id);
    if session_dir.exists() {
        remove_dir_best_effort(&session_dir).await;
    }
    Ok(Json(serde_json::json!({ "aborted": true })))
}

async fn read_preview_multipart(
    mut multipart: Multipart,
) -> Result<ParsedPreviewMultipart, HttpError> {
    let mut file_name = String::from("upload.bin");
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut options: BTreeMap<String, String> = BTreeMap::new();

    while let Some(field) = multipart.next_field().await.map_err(|err| {
        HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            format!("multipart error: {err}"),
        ))
    })? {
        let name = field.name().unwrap_or_default().to_owned();
        if name == "tenant_id" {
            return Err(HttpError(AppError::bad(
                "INVALID_ARGUMENT",
                "tenant_id parameter is forbidden",
            )));
        }
        if name == "file" {
            if let Some(orig) = field.file_name() {
                file_name = clean_client_filename(orig);
            }
            let bytes = field.bytes().await.map_err(|err| {
                HttpError(AppError::bad(
                    "INVALID_ARGUMENT",
                    format!("read file failed: {err}"),
                ))
            })?;
            file_bytes = Some(bytes.to_vec());
            continue;
        }
        let text_val = field.text().await.map_err(|err| {
            HttpError(AppError::bad(
                "INVALID_ARGUMENT",
                format!("invalid field '{name}': {err}"),
            ))
        })?;
        if matches!(
            name.as_str(),
            "log_format"
                | "json_explode"
                | "ocr"
                | "parser_engine"
                | "record_tag"
                | "split_by"
                | "parse_nested_json"
        ) && !text_val.trim().is_empty()
        {
            options.insert(name, text_val.trim().to_owned());
        }
    }

    let raw_bytes = file_bytes
        .ok_or_else(|| HttpError(AppError::bad("INVALID_ARGUMENT", "missing 'file' field")))?;
    if raw_bytes.is_empty() {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "uploaded file cannot be empty",
        )));
    }
    Ok(ParsedPreviewMultipart {
        file_name,
        raw_bytes,
        options,
    })
}

/// Dry-run parse preview (`POST /api/axhub/uploads/preview`).
pub(crate) async fn preview_upload_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    multipart: Multipart,
) -> Result<Json<UnifiedParseResponse>, HttpError> {
    principal.require(Permission::DataSync)?;
    let ParsedPreviewMultipart {
        file_name,
        raw_bytes,
        options,
    } = read_preview_multipart(multipart).await?;
    let timezone = state
        .store
        .get_tenant_timezone(&principal.tenant_id)
        .await?;
    let parsed = state
        .sidecar
        .parse_preview(
            &principal.tenant_id,
            &timezone,
            &file_name,
            raw_bytes,
            &options,
        )
        .await?;
    Ok(Json(parsed))
}

/// Reads an upload lifecycle record (`GET /api/axhub/uploads/{id}`).
pub(crate) async fn get_upload_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<UploadRecord>, HttpError> {
    principal.require(Permission::DataRead)?;
    let rec = state
        .store
        .get_upload(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("UPLOAD_NOT_FOUND"))?;
    Ok(Json(rec))
}
