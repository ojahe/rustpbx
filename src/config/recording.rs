use super::*;

#[derive(Debug, Clone, Deserialize, Serialize, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RecordingDirection {
    Inbound,
    Outbound,
    Internal,
}

impl RecordingDirection {
    pub fn matches(&self, direction: &DialDirection) -> bool {
        matches!(
            (self, direction),
            (RecordingDirection::Inbound, DialDirection::Inbound)
                | (RecordingDirection::Outbound, DialDirection::Outbound)
                | (RecordingDirection::Internal, DialDirection::Internal)
        )
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RecordingType {
    /// Local WAV file under `[recording].path`, archived by RecordingUploadHook.
    #[default]
    Local,
    /// WAV file uploaded via HTTP.
    Http,
    /// WAV file uploaded to S3-compatible storage.
    S3,
    /// RTP captured by SipflowRecorder into the `[sipflow]` backend.
    /// Media upload (if any) is handled by `[sipflow.upload].media`.
    Sipflow,
}

impl RecordingType {
    /// `local` / `http` / `s3` own file media; `sipflow` does not.
    pub fn is_file_media(self) -> bool {
        matches!(self, Self::Local | Self::Http | Self::S3)
    }
}

/// Signaling point at which `auto_start` installs the selected recorder.
#[derive(Debug, Clone, Deserialize, Serialize, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RecordingAutoStartAt {
    /// Start as soon as the caller media connection is set up, whether that
    /// connection is exposed through a provisional or final response.
    #[default]
    Media,
    /// Wait until caller media is ready for the final 200 response.
    Answer,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "snake_case")]
pub struct RecordingPolicy {
    pub enabled: Option<bool>,
    #[serde(rename = "type")]
    pub recording_type: Option<RecordingType>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub directions: Vec<RecordingDirection>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub caller_allow: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub caller_deny: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub callee_allow: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub callee_deny: Vec<String>,
    pub auto_start: Option<bool>,
    pub auto_start_at: Option<RecordingAutoStartAt>,
    /// Routed applications exempt from auto recording. Only meaningful when
    /// `auto_start` is true: the listed targets install no auto recorder.
    /// Empty/omitted = auto-record everything (historical behaviour). With
    /// `["ivr"]`, IVR-routed calls record only via their smart-node
    /// `record start` actions, giving separate IVR / agent segments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_start_except: Vec<String>,
    /// Delete the recording of a call that was never answered (only early
    /// media was captured) instead of keeping and uploading it. Default false.
    pub discard_unanswered: Option<bool>,
    pub filename_pattern: Option<String>,
    /// Live file output rate in Hz; explicit values select resampled PCM WAV.
    pub samplerate: Option<u32>,
    /// Live file flush interval in milliseconds, not RTP packetization.
    pub ptime: Option<u32>,
    pub path: Option<String>,
    pub url: Option<String>,
    pub headers: Option<HashMap<String, String>>,
    /// HTTP upload method for `type = "http"` (default `POST`).
    #[serde(default)]
    pub method: Option<String>,
    /// Multipart field carrying the binary payload (default `recording`).
    #[serde(default)]
    pub file_field: Option<String>,
    /// Multipart field carrying the payload as text (mutually exclusive with
    /// `file_field`). When set, the WAV/JSONL payload is sent as this text
    /// field instead of a binary file part.
    #[serde(default)]
    pub body_field: Option<String>,
    /// File name sent in the multipart part. Defaults to the local file name.
    #[serde(default)]
    pub file_name: Option<String>,
    /// MIME type of the binary payload (default `audio/wav`).
    #[serde(default)]
    pub content_type: Option<String>,
    /// Extra text form fields; values support `{call_id}` / `{track_id}` /
    /// `{filename}` / `{key}` placeholders.
    #[serde(default)]
    pub fields: Option<HashMap<String, String>>,
    /// Dot-path into a JSON response holding the uploaded object URL.
    #[serde(default)]
    pub response_url_path: Option<String>,
    /// Business-level success rule evaluated against the JSON response.
    #[serde(default)]
    pub response_success: Option<crate::http_util::SuccessRule>,
    /// TCP connect timeout in milliseconds (default 3000).
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    /// Total request timeout in milliseconds (default 10000).
    #[serde(default)]
    pub request_timeout_ms: Option<u64>,
    pub vendor: Option<crate::storage::S3Vendor>,
    pub bucket: Option<String>,
    pub region: Option<String>,
    pub access_key: Option<String>,
    pub secret_key: Option<String>,
    pub endpoint: Option<String>,
    pub root: Option<String>,
    /// Deprecated: ignored. Use `type = "local"|"http"|"s3"` for WAV media, or
    /// `type = "sipflow"` for SipFlow RTP capture. Kept for config compatibility.
    #[serde(default)]
    pub force_file: Option<bool>,
    /// Deprecated: use `stereo_mode` instead. Direct stereo channel swap,
    /// honoured only when no layer configures `stereo_mode`.
    #[serde(default)]
    pub stereo_swap: Option<bool>,
    /// Stereo channel assignment policy: `caller_left` (default),
    /// `callee_left` (≈ legacy `stereo_swap = true`), `external_left`
    /// (external party → left, internal → right) or `external_right`
    /// (external party → right, internal → left).
    /// The external policies fall back to caller-left / caller-right when the
    /// sides cannot be distinguished. Configuring this at any layer supersedes
    /// the legacy `stereo_swap`.
    #[serde(default)]
    pub stereo_mode: Option<crate::media::recorder::StereoChannelMode>,
    /// Local recording subdirectory layout: `daily` (default, `YYYYMMDD`) or
    /// `hourly` (`YYYYMMDD/HH`). Auto-generated recordings are written directly
    /// under `{path}/YYYYMMDD[/HH]/`.
    #[serde(default)]
    pub subdir: Option<String>,
    /// Lifetime in seconds of presigned download URLs generated on demand for
    /// S3-uploaded recordings. Defaults to 86400 (24h); the SigV4 signature
    /// used by S3/S3-compatible services (AWS, Aliyun OSS, Tencent COS…)
    /// caps validity at 7 days (604800), so larger values are clamped.
    #[serde(default)]
    pub signed_url_expiry_secs: Option<u64>,
    /// Background scan interval for `.upload_failed.*` markers (seconds).
    /// Default 60 when unset; set `0` to disable the retry worker.
    #[serde(default)]
    pub retry_interval_secs: Option<u64>,
    /// Max retry attempts per failed upload before giving up (marker kept).
    /// Default 30 (~30 min at 60s interval).
    #[serde(default)]
    pub retry_max_attempts: Option<u32>,
    /// Upload completion SLA window in seconds (hangup/first-fail → success).
    /// Default 600 (10 minutes). Breaches increment a Prometheus counter.
    #[serde(default)]
    pub upload_sla_secs: Option<u64>,
    /// Keep the local recording file for N days **after a successful upload**
    /// before cleanup (acceptance §3.2.5 归档: 上传后本地保留 10 天). `0`
    /// (default) = delete immediately on upload success (historical
    /// behaviour). Files still pending upload (`.upload_failed` marker
    /// present) are never swept. Sweep runs on the retry worker cycle.
    #[serde(default)]
    pub keep_local_days: Option<u32>,
    /// System-managed outbound ringback stage: when true, every originate
    /// call records its pre-answer slice (`segment_type = "ringing"`) without
    /// needing the per-request `record` option, and the slice is KEPT when the
    /// call is answered (own upload target via `[recording.sources.ringing]`,
    /// own CDR segment). Unset/false preserves the historical behavior:
    /// ringback is captured only with a `record` option and deleted on answer.
    #[serde(default)]
    pub record_ringing: Option<bool>,
    /// Per-source S3 upload target overrides, keyed by canonical source tag
    /// (`full` / `ivr` / `agent` / `consult` / `ringing` / `voicemail` /
    /// `external`). Effective only when `type = "s3"`; each entry is an
    /// independent bucket (own vendor/endpoint/credentials). Media whose
    /// source has no entry uploads to the main bucket fields above.
    #[serde(default)]
    pub sources: Option<HashMap<String, RecordingS3Target>>,
    /// Video call recording (P2P per-leg MP4). Off by default; when enabled,
    /// a call whose negotiated SDP carries an H264 video m-line additionally
    /// records each leg's video as `{base}_caller.mp4` / `{base}_callee.mp4`
    /// next to the WAV artifact.
    #[serde(default)]
    pub video: Option<VideoRecordingConfig>,
}

/// `[recording.video]` — video recording options.
#[derive(Debug, Clone, Deserialize, Serialize, Default, PartialEq)]
pub struct VideoRecordingConfig {
    /// Master switch. Video recording additionally requires the call to have
    /// negotiated H264 video (`VideoPolicy::PassThrough` keeps video on the
    /// legs; `Strip` removes it, leaving a plain audio recording).
    #[serde(default)]
    pub enabled: bool,
    /// Video codec to record. Only `h264` is supported today (VP8 negotiated
    /// calls degrade to the audio-only WAV).
    #[serde(default)]
    pub codec: Option<String>,
}

impl VideoRecordingConfig {
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn h264_enabled(&self) -> bool {
        self.enabled
            && self
                .codec
                .as_deref()
                .map(|codec| codec.eq_ignore_ascii_case("h264"))
                .unwrap_or(true)
    }
}

/// One `[recording.sources.<tag>]` entry: an independent S3-compatible upload
/// target for a single recording source. `bucket` is required; every other
/// field is per-entry (a source target does NOT inherit the main `[recording]`
/// credentials/endpoint — specify what the target bucket needs).
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct RecordingS3Target {
    pub bucket: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<crate::storage::S3Vendor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Omitted/empty together selects anonymous/public access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Optional object-key prefix for this source's uploads (independent of
    /// the main `[recording].root`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
}

impl RecordingPolicy {
    /// Effective media destination, applying deprecated `force_file` as a
    /// migration hint (force file media when set true with `type = sipflow`).
    pub fn effective_recording_type(&self) -> RecordingType {
        let mut ty = self.recording_type.unwrap_or_default();
        if self.force_file == Some(true) && ty == RecordingType::Sipflow {
            ty = RecordingType::Local;
        }
        ty
    }

    /// Whether auto-start covers a call routed to `app_name`
    /// (`dialplan.flow = Application { app_name }`); `None` for
    /// non-application flows (plain dial / queue / bridge). `auto_start_except`
    /// empty = everything is covered; listed targets (e.g. `"ivr"`) are
    /// exempt from the auto recorder.
    pub fn auto_start_covers_app(&self, app_name: Option<&str>) -> bool {
        if self.auto_start_except.is_empty() {
            return true;
        }
        // Non-application flows have no name to match — never exempt.
        let Some(app_name) = app_name else {
            return true;
        };
        !self
            .auto_start_except
            .iter()
            .any(|s| s.trim().eq_ignore_ascii_case(app_name.trim()))
    }

    pub fn new_recording_config(&self) -> CallRecordingConfig {
        crate::call::CallRecordingConfig {
            enabled: self.enabled.unwrap_or(false),
            auto_start: self.auto_start.unwrap_or(true),
            auto_start_at: self.auto_start_at.unwrap_or_default(),
            discard_unanswered: self.discard_unanswered.unwrap_or(false),
            recording_type: self.effective_recording_type(),
            stereo_swap: self.stereo_swap.unwrap_or(false),
            stereo_mode: self.stereo_mode,
            option: None,
        }
    }
    pub fn recorder_path(&self) -> String {
        self.path
            .as_ref()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .unwrap_or_else(default_config_recorder_path)
    }

    /// Merge `overrides` on top of `self` (`self` = lower-priority base such as
    /// global config, `overrides` = higher-priority layer such as trunk or
    /// dialplan). Every `Some` / non-empty field in `overrides` wins.
    pub fn merge_with(&self, overrides: &RecordingPolicy) -> RecordingPolicy {
        let mut merged = self.clone();
        if overrides.enabled.is_some() {
            merged.enabled = overrides.enabled;
        }
        if overrides.recording_type.is_some() {
            merged.recording_type = overrides.recording_type;
        }
        if !overrides.directions.is_empty() {
            merged.directions = overrides.directions.clone();
        }
        if !overrides.caller_allow.is_empty() {
            merged.caller_allow = overrides.caller_allow.clone();
        }
        if !overrides.caller_deny.is_empty() {
            merged.caller_deny = overrides.caller_deny.clone();
        }
        if !overrides.callee_allow.is_empty() {
            merged.callee_allow = overrides.callee_allow.clone();
        }
        if !overrides.callee_deny.is_empty() {
            merged.callee_deny = overrides.callee_deny.clone();
        }
        if overrides.auto_start.is_some() {
            merged.auto_start = overrides.auto_start;
        }
        if overrides.auto_start_at.is_some() {
            merged.auto_start_at = overrides.auto_start_at;
        }
        if !overrides.auto_start_except.is_empty() {
            merged.auto_start_except = overrides.auto_start_except.clone();
        }
        if overrides.discard_unanswered.is_some() {
            merged.discard_unanswered = overrides.discard_unanswered;
        }
        if overrides.filename_pattern.is_some() {
            merged.filename_pattern = overrides.filename_pattern.clone();
        }
        if overrides.samplerate.is_some() {
            merged.samplerate = overrides.samplerate;
        }
        if overrides.ptime.is_some() {
            merged.ptime = overrides.ptime;
        }
        if overrides
            .path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            merged.path = overrides.path.clone();
        }
        if overrides
            .subdir
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            merged.subdir = overrides.subdir.clone();
        }
        if overrides.stereo_swap.is_some() {
            merged.stereo_swap = overrides.stereo_swap;
        }
        if overrides.stereo_mode.is_some() {
            merged.stereo_mode = overrides.stereo_mode;
        }
        if overrides.url.is_some() {
            merged.url = overrides.url.clone();
        }
        if overrides.headers.is_some() {
            merged.headers = overrides.headers.clone();
        }
        if overrides.vendor.is_some() {
            merged.vendor = overrides.vendor.clone();
        }
        if overrides.bucket.is_some() {
            merged.bucket = overrides.bucket.clone();
        }
        if overrides.region.is_some() {
            merged.region = overrides.region.clone();
        }
        if overrides.access_key.is_some() {
            merged.access_key = overrides.access_key.clone();
        }
        if overrides.secret_key.is_some() {
            merged.secret_key = overrides.secret_key.clone();
        }
        if overrides.endpoint.is_some() {
            merged.endpoint = overrides.endpoint.clone();
        }
        if overrides.root.is_some() {
            merged.root = overrides.root.clone();
        }
        if overrides.force_file.is_some() {
            merged.force_file = overrides.force_file;
        }
        if overrides.video.is_some() {
            merged.video = overrides.video.clone();
        }
        merged
    }

    /// Target directory for new auto-generated recordings:
    /// `{path}/{YYYYMMDD}` (`daily`, default) or `{path}/{YYYYMMDD}/{HH}`
    /// (`hourly`). Explicit paths passed by RWI/IVR bypass this helper.
    pub fn recording_output_dir(&self, at: chrono::DateTime<chrono::Utc>) -> std::path::PathBuf {
        let subdir = crate::callrecord::RecordingSubdir::parse(self.subdir.as_deref());
        std::path::PathBuf::from(self.recorder_path()).join(subdir.relative_dir(at))
    }

    /// Build the generic HTTP upload config for `type = "http"`. Defaults
    /// preserve the historical wire format (multipart field `recording`,
    /// `audio/wav`). Returns `None` when no `url` is configured.
    pub fn http_upload_config(&self) -> Option<crate::http_util::HttpUploadConfig> {
        let url = self
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())?
            .to_string();
        Some(crate::http_util::HttpUploadConfig {
            url,
            method: self.method.clone(),
            headers: self.headers.clone(),
            file_field: self
                .file_field
                .clone()
                .or_else(|| Some("recording".to_string())),
            body_field: self.body_field.clone(),
            file_name: self.file_name.clone(),
            content_type: self
                .content_type
                .clone()
                .or_else(|| Some("audio/wav".to_string())),
            fields: self.fields.clone(),
            response_url_path: self.response_url_path.clone(),
            response_success: self.response_success.clone(),
            connect_timeout_ms: self.connect_timeout_ms,
            request_timeout_ms: self.request_timeout_ms,
        })
    }

    /// True when the `[recording]` upload path should handle WAV artifacts.
    pub fn uploads_recording(&self) -> bool {
        self.enabled.unwrap_or(false) && self.effective_recording_type().is_file_media()
    }

    /// Lifetime of on-demand presigned recording URLs, clamped to the SigV4
    /// 7-day maximum (see [`crate::storage::MAX_PRESIGN_EXPIRY_SECS`]).
    pub fn effective_signed_url_expiry_secs(&self) -> u64 {
        const DEFAULT_SIGNED_URL_EXPIRY_SECS: u64 = 86_400;
        self.signed_url_expiry_secs
            .unwrap_or(DEFAULT_SIGNED_URL_EXPIRY_SECS)
            .clamp(1, crate::storage::MAX_PRESIGN_EXPIRY_SECS)
    }

    /// Seconds between `.upload_failed.*` scan passes. `0` disables retry.
    pub fn effective_retry_interval_secs(&self) -> u64 {
        self.retry_interval_secs.unwrap_or(60)
    }

    pub fn effective_retry_max_attempts(&self) -> u32 {
        self.retry_max_attempts.unwrap_or(30).max(1)
    }

    /// Hangup/fail → upload-success SLA window (default 10 minutes).
    pub fn effective_upload_sla_secs(&self) -> u64 {
        self.upload_sla_secs.unwrap_or(600).max(1)
    }

    /// Local retention (days) after a successful upload before cleanup.
    /// `0` = delete immediately on upload success (historical behaviour).
    pub fn effective_keep_local_days(&self) -> u32 {
        self.keep_local_days.unwrap_or(0)
    }

    /// Whether the system-managed outbound ringback stage should be recorded
    /// (`[recording].record_ringing`): captured for every originate call and
    /// kept even when the call is answered.
    pub fn record_ringing_enabled(&self) -> bool {
        self.record_ringing.unwrap_or(false)
    }

    pub fn ensure_defaults(&mut self) -> bool {
        if self
            .path
            .as_ref()
            .map(|p| p.trim().is_empty())
            .unwrap_or(true)
        {
            self.path = Some(default_config_recorder_path());
            true
        } else {
            false
        }
    }
}

