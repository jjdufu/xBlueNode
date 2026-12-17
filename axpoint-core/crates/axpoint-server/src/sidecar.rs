//! HTTP client adapter (`HttpSidecarClient`) implementing [`SidecarPort`] against `axpoint-parser`.

use std::collections::BTreeMap;
use std::time::Duration;

use axpoint_domain::AppError;
use axpoint_domain::analytics::{
    ForecastRunRequest, ForecastRunResponse, MaterializeRequest, SidecarScoreEvaluateRequest,
    SidecarScoreEvaluateResponse, SidecarScoreTrainRequest, SidecarScoreTrainResponse,
};
use axpoint_domain::axhub::{
    CommitStagingRequest, ConnectionTestResult, ConnectorSpecDto, DecomposePreviewResponse,
    DiscoveredObject, LakeMaintenanceRequest, LakeMaintenanceResult, LakePreviewRequest,
    LakeSnapshotInfo, PreviewResponse, SidecarConnectorRequest, SidecarDecomposePreviewRequest,
    SidecarParseByPathRequest, SidecarPreviewRequest, SidecarSyncRequest, SidecarSyncResult,
    UnifiedParseResponse,
};
use axpoint_domain::enums::ExportFormat;
use axpoint_domain::export::{RenderChartRequest, SidecarExportRequest, SidecarExportResponse};
use axpoint_domain::graph::{SidecarGraphScienceRequest, SidecarGraphScienceResponse};
use axpoint_domain::guard::{
    PiiAnalyzeRequest, PiiAnalyzeResponse, PiiAnonymizeRequest, PiiAnonymizeResponse,
};
use axpoint_domain::ports::SidecarPort;
use axpoint_domain::sim::{
    CausalDiscoverRequest, CausalDiscoverResponse, CausalRcaRequest, CausalRcaResponse,
    FmuSimulateRequest, FmuSimulateResponse, IndustryPhysicsRequest, IndustryPhysicsResponse,
    InfluenceDiagramRequest, InfluenceDiagramResponse, OptimizeSolveRequest, OptimizeSolveResponse,
};
use axpoint_domain::studio::{
    OntologyExportRequest, OntologyExportResponse, OntologyImportRequest, OntologyImportResponse,
    SidecarErLinkRequest, SidecarErLinkResponse,
};
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::telemetry::outbound_traceparent;

const SIDECAR_CHART_TIMEOUT: Duration = Duration::from_secs(30);
const SIDECAR_EXPORT_TIMEOUT: Duration = Duration::from_secs(180);
const SIDECAR_PII_TIMEOUT: Duration = Duration::from_secs(30);
const SIDECAR_SCORING_TIMEOUT: Duration = Duration::from_secs(120);
const SIDECAR_SCIENCE_TIMEOUT: Duration = Duration::from_secs(120);
const SIDECAR_PARSE_PATH_TIMEOUT: Duration = Duration::from_mins(30);
const SIDECAR_COMMIT_STAGING_TIMEOUT: Duration = Duration::from_mins(30);

#[derive(Debug, Deserialize)]
struct SidecarErrorEnvelope {
    #[serde(default)]
    error_code: String,
    #[serde(default)]
    message: String,
}

/// Internal HTTP client communicating with the Python `axpoint-parser` Sidecar.
#[derive(Debug, Clone)]
pub(crate) struct HttpSidecarClient {
    base_url: String,
    http: reqwest::Client,
}

impl HttpSidecarClient {
    /// Creates a new [`HttpSidecarClient`] targeting `base_url` using a preconfigured [`reqwest::Client`].
    pub(crate) fn new(base_url: &str, http: reqwest::Client) -> Self {
        let normalized = base_url.trim_end_matches('/').to_owned();
        Self {
            base_url: normalized,
            http,
        }
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn decode_response<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T, AppError> {
        let status = resp.status();
        if status.is_success() {
            return resp
                .json::<T>()
                .await
                .map_err(|err| AppError::Parser(format!("invalid sidecar JSON payload: {err}")));
        }

        let raw_text = resp.text().await.unwrap_or_default();
        Err(map_sidecar_error(status, &raw_text))
    }

    async fn post_json<Req: Serialize + Sync, Resp: DeserializeOwned>(
        &self,
        path: &str,
        tenant_id: &str,
        timeout: Duration,
        extra_headers: &[(&str, &str)],
        req: &Req,
    ) -> Result<Resp, AppError> {
        let mut builder = self
            .http
            .post(self.endpoint(path))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .timeout(timeout);
        for &(k, v) in extra_headers {
            builder = builder.header(k, v);
        }
        let resp = builder.json(req).send().await.map_err(|err| {
            if err.is_timeout() {
                AppError::Timeout("UPSTREAM_TIMEOUT")
            } else {
                AppError::Parser(format!("sidecar {path} failed: {err}"))
            }
        })?;
        Self::decode_response(resp).await
    }
}

fn map_sidecar_error(status: StatusCode, raw_body: &str) -> AppError {
    let parsed = serde_json::from_str::<SidecarErrorEnvelope>(raw_body).ok();
    let code = parsed.as_ref().map_or_default(|e| e.error_code.trim());
    if code == "UPSTREAM_TIMEOUT" {
        return AppError::Timeout("UPSTREAM_TIMEOUT");
    }
    let msg = parsed
        .as_ref()
        .map(|e| e.message.trim())
        .filter(|m| !m.is_empty())
        .map_or_else(|| raw_body.trim().to_owned(), str::to_owned);

    match status {
        StatusCode::BAD_REQUEST => match code {
            "SCHEMA_INVALID" => AppError::bad("SCHEMA_INVALID", msg),
            "SSRF_BLOCKED" => AppError::bad("SSRF_BLOCKED", msg),
            "PATH_TRAVERSAL_REJECTED" => AppError::bad("PATH_TRAVERSAL_REJECTED", msg),
            "EMBARGO_REQUIRED" => AppError::bad("EMBARGO_REQUIRED", msg),
            _ => AppError::bad("INVALID_ARGUMENT", msg),
        },
        StatusCode::UNAUTHORIZED => AppError::Unauthorized("SIDECAR_UNAUTHORIZED"),
        StatusCode::FORBIDDEN => match code {
            "SSRF_BLOCKED" => AppError::Forbidden("SSRF_BLOCKED"),
            "PACK_DISABLED" => AppError::Forbidden("PACK_DISABLED"),
            _ => AppError::Forbidden("PERMISSION_DENIED"),
        },
        StatusCode::NOT_FOUND => match code {
            "DATASET_NOT_FOUND" => AppError::NotFound("DATASET_NOT_FOUND"),
            _ => AppError::NotFound("RESOURCE_NOT_FOUND"),
        },
        StatusCode::CONFLICT => AppError::Conflict("CONFLICT"),
        StatusCode::PAYLOAD_TOO_LARGE => AppError::PayloadTooLarge("UPLOAD_TOO_LARGE"),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => AppError::Unsupported("UNSUPPORTED_FORMAT"),
        StatusCode::UNPROCESSABLE_ENTITY => match code {
            "SCHEMA_BREAKING_CHANGE" | "SCHEMA_DRIFT_BLOCKED" => AppError::Unprocessable {
                code: "SCHEMA_BREAKING_CHANGE",
                message: msg,
            },
            "QUALITY_BLOCKED" => AppError::Unprocessable {
                code: "QUALITY_BLOCKED",
                message: msg,
            },
            "CONNECTOR_DRIVER_UNAVAILABLE" => AppError::Unprocessable {
                code: "CONNECTOR_DRIVER_UNAVAILABLE",
                message: msg,
            },
            "ENGINE_NOT_INSTALLED" => AppError::Unprocessable {
                code: "ENGINE_NOT_INSTALLED",
                message: msg,
            },
            "INVALID_ARGUMENT" => AppError::Unprocessable {
                code: "INVALID_ARGUMENT",
                message: msg,
            },
            _ => AppError::Unprocessable {
                code: "PARSE_FAILED",
                message: msg,
            },
        },
        StatusCode::NOT_IMPLEMENTED => AppError::Unsupported(if code == "ENGINE_NOT_INSTALLED" {
            "ENGINE_NOT_INSTALLED"
        } else {
            "SIDECAR_NOT_IMPLEMENTED"
        }),
        StatusCode::TOO_MANY_REQUESTS => AppError::RateLimited,
        StatusCode::GATEWAY_TIMEOUT => AppError::Timeout("UPSTREAM_TIMEOUT"),
        _ => AppError::Parser(format!("sidecar HTTP {status}: {msg}")),
    }
}

const fn export_format_slug(format: ExportFormat) -> &'static str {
    match format {
        ExportFormat::Xlsx => "xlsx",
        ExportFormat::Csv => "csv",
        ExportFormat::Pdf => "pdf",
        ExportFormat::Docx => "docx",
        ExportFormat::Pptx => "pptx",
        ExportFormat::Markdown => "markdown",
    }
}

impl HttpSidecarClient {
    /// Invokes `POST /parse/preview` on the Sidecar without persisting staged Parquet files.
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] if parse options cannot be serialized, or [`AppError::Parser`]
    /// if the Sidecar request fails.
    pub(crate) async fn parse_preview(
        &self,
        tenant_id: &str,
        timezone: &str,
        filename: &str,
        bytes: Vec<u8>,
        options: &BTreeMap<String, String>,
    ) -> Result<UnifiedParseResponse, AppError> {
        let part = reqwest::multipart::Part::bytes(bytes).file_name(filename.to_owned());
        let mut form = reqwest::multipart::Form::new().part("file", part);
        if !options.is_empty() {
            let opts_json = serde_json::to_string(options).map_err(|err| {
                AppError::bad(
                    "INVALID_ARGUMENT",
                    format!("invalid parse options JSON: {err}"),
                )
            })?;
            form = form.text("options", opts_json);
        }

        let resp = self
            .http
            .post(self.endpoint("/parse/preview"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("X-AxPoint-Timezone", timezone)
            .header("traceparent", outbound_traceparent())
            .multipart(form)
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /parse/preview failed: {err}")))?;

        Self::decode_response(resp).await
    }
}

impl SidecarPort for HttpSidecarClient {
    async fn parse_unified(
        &self,
        tenant_id: &str,
        timezone: &str,
        filename: &str,
        bytes: Vec<u8>,
        options: &BTreeMap<String, String>,
    ) -> Result<UnifiedParseResponse, AppError> {
        let part = reqwest::multipart::Part::bytes(bytes).file_name(filename.to_owned());
        let mut form = reqwest::multipart::Form::new().part("file", part);
        if !options.is_empty() {
            let opts_json = serde_json::to_string(options).map_err(|err| {
                AppError::bad(
                    "INVALID_ARGUMENT",
                    format!("invalid parse options JSON: {err}"),
                )
            })?;
            form = form.text("options", opts_json);
        }

        let resp = self
            .http
            .post(self.endpoint("/parse/unified"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("X-AxPoint-Timezone", timezone)
            .header("traceparent", outbound_traceparent())
            .multipart(form)
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /parse/unified failed: {err}")))?;

        Self::decode_response(resp).await
    }

    async fn parse_unified_by_path(
        &self,
        tenant_id: &str,
        timezone: &str,
        relative_path: &str,
        filename: &str,
        options: &BTreeMap<String, String>,
    ) -> Result<UnifiedParseResponse, AppError> {
        let req_body = SidecarParseByPathRequest {
            relative_path: relative_path.to_owned(),
            filename: filename.to_owned(),
            options: options.clone(),
        };
        let resp = self
            .http
            .post(self.endpoint("/parse/unified_by_path"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("X-AxPoint-Timezone", timezone)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_PARSE_PATH_TIMEOUT)
            .json(&req_body)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("SIDECAR_PARSE_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar /parse/unified_by_path failed: {err}"))
                }
            })?;

        Self::decode_response(resp).await
    }

    async fn list_connector_types(
        &self,
        tenant_id: &str,
    ) -> Result<Vec<ConnectorSpecDto>, AppError> {
        let resp = self
            .http
            .get(self.endpoint("/connectors/types"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /connectors/types failed: {err}")))?;

        Self::decode_response(resp).await
    }

    async fn test_connector(
        &self,
        tenant_id: &str,
        req: &SidecarConnectorRequest,
    ) -> Result<ConnectionTestResult, AppError> {
        let mut builder = self
            .http
            .post(self.endpoint("/connectors/test"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent());
        if let Some(pack_id) = &req.enabled_pack {
            builder = builder.header("X-AxPoint-Enabled-Pack", pack_id);
        }
        let resp =
            builder.json(req).send().await.map_err(|err| {
                AppError::Parser(format!("sidecar /connectors/test failed: {err}"))
            })?;

        Self::decode_response(resp).await
    }

    async fn discover_connector(
        &self,
        tenant_id: &str,
        req: &SidecarConnectorRequest,
    ) -> Result<Vec<DiscoveredObject>, AppError> {
        let mut builder = self
            .http
            .post(self.endpoint("/connectors/discover"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent());
        if let Some(pack_id) = &req.enabled_pack {
            builder = builder.header("X-AxPoint-Enabled-Pack", pack_id);
        }
        let resp = builder.json(req).send().await.map_err(|err| {
            AppError::Parser(format!("sidecar /connectors/discover failed: {err}"))
        })?;

        Self::decode_response(resp).await
    }

    async fn preview_connector(
        &self,
        tenant_id: &str,
        req: &SidecarPreviewRequest,
    ) -> Result<PreviewResponse, AppError> {
        let mut builder = self
            .http
            .post(self.endpoint("/connectors/preview"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent());
        if let Some(pack_id) = &req.enabled_pack {
            builder = builder.header("X-AxPoint-Enabled-Pack", pack_id);
        }
        let resp = builder.json(req).send().await.map_err(|err| {
            AppError::Parser(format!("sidecar /connectors/preview failed: {err}"))
        })?;

        Self::decode_response(resp).await
    }

    async fn sync_dataset(
        &self,
        tenant_id: &str,
        timezone: &str,
        req: &SidecarSyncRequest,
        timeout_secs: u64,
    ) -> Result<SidecarSyncResult, AppError> {
        let mut builder = self
            .http
            .post(self.endpoint("/connectors/sync"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("X-AxPoint-Timezone", timezone)
            .header("traceparent", outbound_traceparent())
            .timeout(Duration::from_secs(timeout_secs.max(1)));
        if let Some(pack_id) = &req.enabled_pack {
            builder = builder.header("X-AxPoint-Enabled-Pack", pack_id);
        }
        let resp = builder.json(req).send().await.map_err(|err| {
            if err.is_timeout() {
                AppError::Timeout("SIDECAR_SYNC_TIMEOUT")
            } else {
                AppError::Parser(format!("sidecar /connectors/sync failed: {err}"))
            }
        })?;

        Self::decode_response(resp).await
    }

    async fn commit_staging(
        &self,
        tenant_id: &str,
        timezone: &str,
        req: &CommitStagingRequest,
    ) -> Result<Vec<SidecarSyncResult>, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/lake/commit_staging"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("X-AxPoint-Timezone", timezone)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_COMMIT_STAGING_TIMEOUT)
            .json(req)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("SIDECAR_COMMIT_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar /lake/commit_staging failed: {err}"))
                }
            })?;

        Self::decode_response(resp).await
    }

    async fn preview_lake(
        &self,
        tenant_id: &str,
        req: &LakePreviewRequest,
    ) -> Result<PreviewResponse, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/lake/preview"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .json(req)
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /lake/preview failed: {err}")))?;

        Self::decode_response(resp).await
    }

    async fn list_snapshots(
        &self,
        tenant_id: &str,
        lake_table: &str,
    ) -> Result<Vec<LakeSnapshotInfo>, AppError> {
        let resp = self
            .http
            .get(self.endpoint("/lake/snapshots"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .query(&[("tenant_id", tenant_id), ("lake_table", lake_table)])
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /lake/snapshots failed: {err}")))?;

        Self::decode_response(resp).await
    }

    async fn run_maintenance(
        &self,
        tenant_id: &str,
        req: &LakeMaintenanceRequest,
    ) -> Result<LakeMaintenanceResult, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/lake/maintenance"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .json(req)
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /lake/maintenance failed: {err}")))?;

        Self::decode_response(resp).await
    }

    async fn drop_lake_table(&self, tenant_id: &str, lake_table: &str) -> Result<(), AppError> {
        let resp = self
            .http
            .post(self.endpoint("/lake/drop_table"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .json(&serde_json::json!({
                "tenant_id": tenant_id,
                "lake_table": lake_table,
            }))
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /lake/drop_table failed: {err}")))?;

        let _: serde_json::Value = Self::decode_response(resp).await?;
        Ok(())
    }

    async fn materialize_derived_view(
        &self,
        tenant_id: &str,
        timezone: &str,
        req: &MaterializeRequest,
    ) -> Result<SidecarSyncResult, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/lake/materialize"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("X-AxPoint-Timezone", timezone)
            .header("traceparent", outbound_traceparent())
            .json(req)
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /lake/materialize failed: {err}")))?;

        Self::decode_response(resp).await
    }

    async fn list_reference_catalog(
        &self,
    ) -> Result<Vec<axpoint_domain::axhub::ReferenceDatasetSpec>, AppError> {
        let resp = self
            .http
            .get(self.endpoint("/reference/catalog"))
            .header("traceparent", outbound_traceparent())
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /reference/catalog failed: {err}")))?;

        Self::decode_response(resp).await
    }

    async fn install_reference_dataset(
        &self,
        tenant_id: &str,
        timezone: &str,
        req: &axpoint_domain::axhub::InstallReferenceSidecarRequest,
    ) -> Result<SidecarSyncResult, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/reference/install"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("X-AxPoint-Timezone", timezone)
            .header("traceparent", outbound_traceparent())
            .json(req)
            .send()
            .await
            .map_err(|err| AppError::Parser(format!("sidecar /reference/install failed: {err}")))?;

        Self::decode_response(resp).await
    }

    async fn render_chart(
        &self,
        tenant_id: &str,
        req: &RenderChartRequest,
    ) -> Result<Vec<u8>, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/render/chart"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_CHART_TIMEOUT)
            .json(req)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("UPSTREAM_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar /render/chart failed: {err}"))
                }
            })?;

        let status = resp.status();
        if status.is_success() {
            let bytes = resp
                .bytes()
                .await
                .map_err(|err| AppError::Parser(format!("sidecar chart bytes failed: {err}")))?;
            return Ok(bytes.to_vec());
        }

        let raw_text = resp.text().await.unwrap_or_default();
        Err(map_sidecar_error(status, &raw_text))
    }

    async fn export_document(
        &self,
        tenant_id: &str,
        timezone: &str,
        format: ExportFormat,
        req: &SidecarExportRequest,
    ) -> Result<SidecarExportResponse, AppError> {
        let path = format!("/export/{}", export_format_slug(format));
        let resp = self
            .http
            .post(self.endpoint(&path))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("X-AxPoint-Timezone", timezone)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_EXPORT_TIMEOUT)
            .json(req)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("UPSTREAM_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar {path} failed: {err}"))
                }
            })?;

        Self::decode_response(resp).await
    }

    async fn analyze_pii(
        &self,
        tenant_id: &str,
        req: &PiiAnalyzeRequest,
    ) -> Result<PiiAnalyzeResponse, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/pii/analyze"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_PII_TIMEOUT)
            .json(req)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("UPSTREAM_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar /pii/analyze failed: {err}"))
                }
            })?;

        Self::decode_response(resp).await
    }

    async fn anonymize_pii(
        &self,
        tenant_id: &str,
        req: &PiiAnonymizeRequest,
    ) -> Result<PiiAnonymizeResponse, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/pii/anonymize"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_PII_TIMEOUT)
            .json(req)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("UPSTREAM_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar /pii/anonymize failed: {err}"))
                }
            })?;

        Self::decode_response(resp).await
    }

    async fn evaluate_tabular_score(
        &self,
        tenant_id: &str,
        req: &SidecarScoreEvaluateRequest,
    ) -> Result<SidecarScoreEvaluateResponse, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/scoring/evaluate"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_SCORING_TIMEOUT)
            .json(req)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("UPSTREAM_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar /scoring/evaluate failed: {err}"))
                }
            })?;

        Self::decode_response(resp).await
    }

    async fn train_tabular_ranker(
        &self,
        tenant_id: &str,
        req: &SidecarScoreTrainRequest,
    ) -> Result<SidecarScoreTrainResponse, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/scoring/train"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_SCORING_TIMEOUT)
            .json(req)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("UPSTREAM_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar /scoring/train failed: {err}"))
                }
            })?;

        Self::decode_response(resp).await
    }

    async fn decompose_lake_preview(
        &self,
        tenant_id: &str,
        req: &SidecarDecomposePreviewRequest,
    ) -> Result<DecomposePreviewResponse, AppError> {
        let resp = self
            .http
            .post(self.endpoint("/lake/decompose_preview"))
            .header("X-AxPoint-Tenant", tenant_id)
            .header("traceparent", outbound_traceparent())
            .timeout(SIDECAR_SCORING_TIMEOUT)
            .json(req)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AppError::Timeout("UPSTREAM_TIMEOUT")
                } else {
                    AppError::Parser(format!("sidecar /lake/decompose_preview failed: {err}"))
                }
            })?;

        Self::decode_response(resp).await
    }

    async fn run_er_link(
        &self,
        tenant_id: &str,
        req: &SidecarErLinkRequest,
    ) -> Result<SidecarErLinkResponse, AppError> {
        self.post_json("/er/link", tenant_id, SIDECAR_SCIENCE_TIMEOUT, &[], req)
            .await
    }

    async fn export_ontology(
        &self,
        tenant_id: &str,
        req: &OntologyExportRequest,
    ) -> Result<OntologyExportResponse, AppError> {
        self.post_json(
            "/ontology/export",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[],
            req,
        )
        .await
    }

    async fn import_ontology(
        &self,
        tenant_id: &str,
        req: &OntologyImportRequest,
    ) -> Result<OntologyImportResponse, AppError> {
        self.post_json(
            "/ontology/import",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[],
            req,
        )
        .await
    }

    async fn run_forecast(
        &self,
        tenant_id: &str,
        req: &ForecastRunRequest,
    ) -> Result<ForecastRunResponse, AppError> {
        self.post_json(
            "/forecast/run",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[],
            req,
        )
        .await
    }

    async fn run_science_graph_algo(
        &self,
        tenant_id: &str,
        req: &SidecarGraphScienceRequest,
    ) -> Result<SidecarGraphScienceResponse, AppError> {
        self.post_json(
            "/graph/science/run",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[],
            req,
        )
        .await
    }

    async fn run_causal_discover(
        &self,
        tenant_id: &str,
        req: &CausalDiscoverRequest,
    ) -> Result<CausalDiscoverResponse, AppError> {
        self.post_json(
            "/causal/discover",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[],
            req,
        )
        .await
    }

    async fn run_causal_rca(
        &self,
        tenant_id: &str,
        req: &CausalRcaRequest,
    ) -> Result<CausalRcaResponse, AppError> {
        self.post_json("/causal/rca", tenant_id, SIDECAR_SCIENCE_TIMEOUT, &[], req)
            .await
    }

    async fn run_causal_influence(
        &self,
        tenant_id: &str,
        req: &InfluenceDiagramRequest,
    ) -> Result<InfluenceDiagramResponse, AppError> {
        self.post_json(
            "/causal/influence-diagram",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[],
            req,
        )
        .await
    }

    async fn run_optimize_solve(
        &self,
        tenant_id: &str,
        req: &OptimizeSolveRequest,
    ) -> Result<OptimizeSolveResponse, AppError> {
        self.post_json(
            "/optimize/solve",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[],
            req,
        )
        .await
    }

    async fn run_fmu_simulate(
        &self,
        tenant_id: &str,
        req: &FmuSimulateRequest,
    ) -> Result<FmuSimulateResponse, AppError> {
        self.post_json(
            "/twin/fmu/simulate",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[],
            req,
        )
        .await
    }

    async fn run_industry_physics(
        &self,
        tenant_id: &str,
        enabled_pack: &str,
        req: &IndustryPhysicsRequest,
    ) -> Result<IndustryPhysicsResponse, AppError> {
        self.post_json(
            "/twin/industry/run",
            tenant_id,
            SIDECAR_SCIENCE_TIMEOUT,
            &[
                ("X-AxPoint-Pack-Enabled", "true"),
                ("X-AxPoint-Enabled-Pack", enabled_pack),
            ],
            req,
        )
        .await
    }
}
