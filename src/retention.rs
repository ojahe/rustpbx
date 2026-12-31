//! Unified per-data-type retention sweeps.
//!
//! Config lives in the `[retention]` section (`cdr_days`, `recording_days`,
//! `transcript_days`, `summary_days`, `voicemail_days`, `sweep_interval_secs`).
//! Unset/zero limits keep that data type forever; tenants under a compliance
//! legal hold are always protected (both their CDR rows and the local files
//! referenced by those CDRs).
//!
//! CDR rows use the per-tenant `rustpbx_compliance_policies.retention_days`
//! first; [`RetentionConfig::cdr_days`] is only the default for tenants with
//! no policy row. Local artifact sweeps classify files by name:
//!
//! - `*.transcript.json` → transcript
//! - `*.summary.json` → summary
//! - audio/video media whose name contains `voicemail` → voicemail
//! - other audio/video media → recording
//!
//! Files with a sibling `.upload_failed.<name>` marker (pending upload retry)
//! are never swept.

use crate::compliance::{PurgeSummary, purge_expired_call_records_with_default};
use crate::config::{CallRecordStorageConfig, Config, RetentionConfig};
use crate::models::call_record::{Column as CallRecordColumn, Entity as CallRecordEntity};
use crate::models::compliance::{Column as PolicyColumn, Entity as PolicyEntity};
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QuerySelect};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Directories swept for local artifacts. Built from the effective config.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetentionRoots {
    /// `[recording].path` (or its default) — recordings, voicemails and
    /// recording-adjacent transcript sidecars.
    pub recording_root: Option<PathBuf>,
    /// Local CDR storage root (`[callrecord] type = "local"`), where
    /// `*.transcript.json` / `*.summary.json` sidecars are written.
    pub cdr_root: Option<PathBuf>,
}

impl RetentionRoots {
    pub fn from_config(config: &Config) -> Self {
        let recording_root = Some(PathBuf::from(config.recorder_path()));
        let cdr_root = match config.callrecord.as_ref().map(|c| &c.storage) {
            Some(CallRecordStorageConfig::Local { root }) => Some(PathBuf::from(root)),
            _ => None,
        };
        Self {
            recording_root,
            cdr_root,
        }
    }
}

/// Artifact category used to pick the matching retention limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    Recording,
    Transcript,
    Summary,
    Voicemail,
    Ignored,
}

const MEDIA_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "ogg", "opus", "pcm", "flac", "m4a", "aac", "mp4", "webm", "mkv",
];

/// Classify a local artifact file by name. Hidden files, upload markers and
/// unknown extensions are [`ArtifactKind::Ignored`].
pub fn classify_artifact(path: &Path) -> ArtifactKind {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return ArtifactKind::Ignored;
    };
    if name.starts_with('.') {
        return ArtifactKind::Ignored;
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".transcript.json") {
        return ArtifactKind::Transcript;
    }
    if lower.ends_with(".summary.json") {
        return ArtifactKind::Summary;
    }
    let is_media = lower
        .rsplit_once('.')
        .is_some_and(|(_, ext)| MEDIA_EXTENSIONS.contains(&ext));
    if !is_media {
        return ArtifactKind::Ignored;
    }
    if lower.contains("voicemail") {
        ArtifactKind::Voicemail
    } else {
        ArtifactKind::Recording
    }
}

/// Per-kind deletion counters for one file sweep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileSweepSummary {
    pub recordings_deleted: u64,
    pub transcripts_deleted: u64,
    pub summaries_deleted: u64,
    pub voicemails_deleted: u64,
    pub bytes_reclaimed: u64,
    pub skipped_protected: u64,
    pub skipped_pending_upload: u64,
    pub errors: u64,
}

impl FileSweepSummary {
    pub fn total_deleted(&self) -> u64 {
        self.recordings_deleted
            + self.transcripts_deleted
            + self.summaries_deleted
            + self.voicemails_deleted
    }
}

/// Combined sweep result for one tick.
#[derive(Debug, Clone, Default)]
pub struct RetentionSweepSummary {
    pub cdr: Option<PurgeSummary>,
    pub files: FileSweepSummary,
}

impl RetentionSweepSummary {
    pub fn has_work(&self) -> bool {
        self.files.total_deleted() > 0
            || self
                .cdr
                .as_ref()
                .is_some_and(|cdr| cdr.deleted.iter().any(|(_, count)| *count > 0) || !cdr.held.is_empty())
    }
}

/// Files protected from deletion because a tenant under legal hold still
/// references them (via `recording_url` or `call_id` in the file name).
#[derive(Debug, Default, Clone)]
struct ProtectedFiles {
    names: HashSet<String>,
    stems: HashSet<String>,
    call_ids: Vec<String>,
    paths: Vec<String>,
}

impl ProtectedFiles {
    fn is_empty(&self) -> bool {
        self.names.is_empty() && self.call_ids.is_empty() && self.paths.is_empty()
    }

    fn insert_cdr(&mut self, call_id: &str, recording_url: Option<&str>) {
        let call_id = call_id.trim().to_ascii_lowercase();
        if call_id.len() >= 4 && !self.call_ids.contains(&call_id) {
            self.call_ids.push(call_id);
        }
        let Some(url) = recording_url.map(str::trim).filter(|u| !u.is_empty()) else {
            return;
        };
        let normalized = url.replace('\\', "/");
        self.paths.push(normalized.to_ascii_lowercase());
        let without_query = normalized.split('?').next().unwrap_or(normalized.as_str());
        let basename = without_query.rsplit('/').next().unwrap_or(without_query);
        if basename.is_empty() {
            return;
        }
        let lower = basename.to_ascii_lowercase();
        self.names.insert(lower.clone());
        if let Some((stem, _)) = lower.rsplit_once('.') {
            self.stems.insert(stem.to_string());
        }
    }

    fn protects(&self, path: &Path) -> bool {
        if self.is_empty() {
            return false;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let lower = name.to_ascii_lowercase();
        if self.names.contains(&lower) {
            return true;
        }
        // Sidecars that share a recording's stem (e.g. `<call>.wav` +
        // `<call>.transcript.json`).
        let candidate_stem = if let Some(stem) = lower
            .strip_suffix(".transcript.json")
            .or_else(|| lower.strip_suffix(".summary.json"))
        {
            stem
        } else {
            lower.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(&lower)
        };
        if self.stems.contains(candidate_stem) {
            return true;
        }
        if self.call_ids.iter().any(|id| lower.contains(id.as_str())) {
            return true;
        }
        let path_str = path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        self.paths
            .iter()
            .any(|protected| path_str == *protected || path_str.ends_with(&format!("/{protected}")))
    }
}

async fn load_protected_files(
    db: &DatabaseConnection,
) -> Result<ProtectedFiles, sea_orm::DbErr> {
    let held: Vec<i64> = PolicyEntity::find()
        .filter(PolicyColumn::LegalHold.eq(true))
        .all(db)
        .await?
        .into_iter()
        .map(|policy| policy.tenant_id)
        .collect();
    let mut protected = ProtectedFiles::default();
    if held.is_empty() {
        return Ok(protected);
    }
    let rows: Vec<(String, Option<String>)> = CallRecordEntity::find()
        .select_only()
        .column(CallRecordColumn::CallId)
        .column(CallRecordColumn::RecordingUrl)
        .filter(CallRecordColumn::TenantId.is_in(held))
        .into_tuple::<(String, Option<String>)>()
        .all(db)
        .await?;
    for (call_id, recording_url) in rows {
        protected.insert_cdr(&call_id, recording_url.as_deref());
    }
    Ok(protected)
}

fn days_for_kind(config: &RetentionConfig, kind: ArtifactKind) -> Option<i64> {
    let days = match kind {
        ArtifactKind::Recording => config.recording_days,
        ArtifactKind::Transcript => config.transcript_days,
        ArtifactKind::Summary => config.summary_days,
        ArtifactKind::Voicemail => config.voicemail_days,
        ArtifactKind::Ignored => None,
    };
    RetentionConfig::effective_days(days)
}

/// Collapse overlapping roots (if one root lies inside another, keep the
/// ancestor only) and skip roots that do not exist.
fn effective_roots(roots: &RetentionRoots) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = [roots.recording_root.as_ref(), roots.cdr_root.as_ref()]
        .into_iter()
        .flatten()
        .map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.clone()))
        .filter(|root| root.is_dir())
        .collect();
    candidates.sort_by_key(|p| p.components().count());
    candidates.dedup();
    let mut kept: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        if kept.iter().any(|ancestor| candidate.starts_with(ancestor)) {
            continue;
        }
        kept.push(candidate);
    }
    kept
}

/// Sweep local artifacts only (used internally and by tests).
async fn sweep_files(
    roots: &RetentionRoots,
    config: &RetentionConfig,
    now: DateTime<Utc>,
    protected: &ProtectedFiles,
) -> FileSweepSummary {
    let mut summary = FileSweepSummary::default();
    let file_days = [
        config.recording_days,
        config.transcript_days,
        config.summary_days,
        config.voicemail_days,
    ];
    if !file_days
        .into_iter()
        .any(|d| d.is_some_and(|v| v > 0))
    {
        return summary;
    }

    for root in effective_roots(roots) {
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(err) => {
                    summary.errors += 1;
                    warn!(dir = %dir.display(), error = %err, "retention sweep could not read directory");
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(err) => {
                        summary.errors += 1;
                        warn!(dir = %dir.display(), error = %err, "retention sweep could not read directory entry");
                        continue;
                    }
                };
                let file_type = match entry.file_type() {
                    Ok(file_type) => file_type,
                    Err(err) => {
                        summary.errors += 1;
                        warn!(path = %entry.path().display(), error = %err, "retention sweep could not stat entry");
                        continue;
                    }
                };
                if file_type.is_dir() {
                    stack.push(entry.path());
                    continue;
                }
                if !file_type.is_file() {
                    continue;
                }
                let path = entry.path();
                let kind = classify_artifact(&path);
                let Some(days) = days_for_kind(config, kind) else {
                    continue;
                };
                let metadata = match std::fs::metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(err) => {
                        summary.errors += 1;
                        warn!(path = %path.display(), error = %err, "retention sweep could not read metadata");
                        continue;
                    }
                };
                let modified = match metadata.modified() {
                    Ok(modified) => modified,
                    Err(_) => continue,
                };
                let modified: DateTime<Utc> = modified.into();
                let cutoff = now - Duration::days(days);
                if modified >= cutoff {
                    continue;
                }
                if protected.protects(&path) {
                    summary.skipped_protected += 1;
                    continue;
                }
                if is_pending_upload(&path) {
                    summary.skipped_pending_upload += 1;
                    continue;
                }
                match tokio::fs::remove_file(&path).await {
                    Ok(()) => {
                        let size = metadata.len();
                        summary.bytes_reclaimed += size;
                        match kind {
                            ArtifactKind::Recording => summary.recordings_deleted += 1,
                            ArtifactKind::Transcript => summary.transcripts_deleted += 1,
                            ArtifactKind::Summary => summary.summaries_deleted += 1,
                            ArtifactKind::Voicemail => summary.voicemails_deleted += 1,
                            ArtifactKind::Ignored => {}
                        }
                        info!(
                            path = %path.display(),
                            kind = ?kind,
                            retention_days = days,
                            size,
                            "retention sweep deleted expired artifact"
                        );
                    }
                    Err(err) => {
                        summary.errors += 1;
                        warn!(path = %path.display(), error = %err, "retention sweep failed to delete artifact");
                    }
                }
            }
        }
    }
    summary
}

/// A file still pending recording upload has a sibling marker file named
/// `.upload_failed.<file name>`; it must not be age-swept.
fn is_pending_upload(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    parent.join(format!(".upload_failed.{name}")).exists()
}

/// Run one unified retention sweep: CDR rows (per-tenant policy, then the
/// configured default) and local artifact files.
pub async fn sweep_retention(
    db: &DatabaseConnection,
    config: &RetentionConfig,
    roots: &RetentionRoots,
    now: DateTime<Utc>,
) -> Result<RetentionSweepSummary> {
    config.validate().map_err(|message| anyhow::anyhow!(message))?;
    let cdr = purge_expired_call_records_with_default(
        db,
        now,
        RetentionConfig::effective_days(config.cdr_days),
    )
    .await?;
    let protected = if config.any_enabled() {
        load_protected_files(db).await?
    } else {
        ProtectedFiles::default()
    };
    let files = sweep_files(roots, config, now, &protected).await;
    if !protected.is_empty() {
        info!(
            protected_names = protected.names.len(),
            protected_call_ids = protected.call_ids.len(),
            "retention sweep honored legal-hold protections"
        );
    }
    Ok(RetentionSweepSummary {
        cdr: Some(cdr),
        files,
    })
}

/// Spawn the periodic unified retention worker. No-op when no day limit is
/// configured or `sweep_interval_secs == 0`.
pub fn spawn_retention_worker(
    db: DatabaseConnection,
    config: RetentionConfig,
    roots: RetentionRoots,
    token: CancellationToken,
) {
    let interval_secs = config.sweep_interval_secs;
    if interval_secs == 0 || !config.any_enabled() {
        return;
    }
    crate::utils::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(interval_secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Skip the immediate first tick so startup is not delayed by a sweep.
        tick.tick().await;
        loop {
            tokio::select! {
                _ = token.cancelled() => break,
                _ = tick.tick() => {}
            }
            match sweep_retention(&db, &config, &roots, Utc::now()).await {
                Ok(summary) => {
                    if summary.has_work() {
                        info!(
                            cdr_deleted = ?summary.cdr.as_ref().map(|c| c.deleted.clone()),
                            cdr_held = ?summary.cdr.as_ref().map(|c| c.held.clone()),
                            files_deleted = summary.files.total_deleted(),
                            bytes_reclaimed = summary.files.bytes_reclaimed,
                            skipped_protected = summary.files.skipped_protected,
                            "retention sweep completed"
                        );
                    }
                }
                Err(err) => warn!(error = %err, "retention sweep failed"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::call_record::ActiveModel as CallRecordActiveModel;
    use crate::models::compliance::ActiveModel as PolicyActiveModel;
    use crate::models::migration::Migrator;
    use sea_orm::ActiveValue::Set;
    use sea_orm::{ActiveModelTrait, Database};
    use sea_orm_migration::MigratorTrait;
    use std::fs::FileTimes;
    use std::time::{Duration as StdDuration, SystemTime};

    fn test_dir(tag: &str) -> anyhow::Result<PathBuf> {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "rustpbx-retention-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn age_file(path: &Path, days_ago: u64) -> anyhow::Result<()> {
        let file = std::fs::OpenOptions::new().write(true).open(path)?;
        let when = SystemTime::now() - StdDuration::from_secs(days_ago * 86_400);
        file.set_times(FileTimes::new().set_modified(when))?;
        Ok(())
    }

    fn write_aged(dir: &Path, name: &str, days_ago: u64) -> anyhow::Result<PathBuf> {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, b"payload")?;
        age_file(&path, days_ago)?;
        Ok(path)
    }

    async fn test_db() -> anyhow::Result<DatabaseConnection> {
        let mut opts = sea_orm::ConnectOptions::new("sqlite::memory:");
        opts.max_connections(1);
        let db = Database::connect(opts).await?;
        Migrator::up(&db, None).await?;
        Ok(db)
    }

    async fn insert_policy(
        db: &DatabaseConnection,
        tenant_id: i64,
        retention_days: i64,
        legal_hold: bool,
    ) -> anyhow::Result<()> {
        PolicyActiveModel {
            tenant_id: Set(tenant_id),
            allowed_destination_countries: Set(String::new()),
            denied_destination_countries: Set(String::new()),
            denied_source_countries: Set(String::new()),
            retention_days: Set(retention_days),
            legal_hold: Set(legal_hold),
            updated_at: Set(Utc::now()),
            updated_by: Set(None),
            ..Default::default()
        }
        .insert(db)
        .await?;
        Ok(())
    }

    async fn insert_cdr(
        db: &DatabaseConnection,
        tenant_id: i64,
        call_id: &str,
        created_at: DateTime<Utc>,
        recording_url: Option<&str>,
    ) -> anyhow::Result<()> {
        CallRecordActiveModel {
            tenant_id: Set(tenant_id),
            call_id: Set(call_id.to_string()),
            direction: Set("inbound".into()),
            status: Set("completed".into()),
            started_at: Set(created_at),
            duration_secs: Set(0),
            has_transcript: Set(false),
            transcript_status: Set("none".into()),
            recording_url: Set(recording_url.map(str::to_string)),
            created_at: Set(created_at),
            updated_at: Set(created_at),
            ..Default::default()
        }
        .insert(db)
        .await?;
        Ok(())
    }

    #[test]
    fn config_parses_validates_and_defaults_interval() -> anyhow::Result<()> {
        let parsed: RetentionConfig = toml::from_str(
            r#"
cdr_days = 365
recording_days = 90
transcript_days = 30
summary_days = 30
voicemail_days = 180
"#,
        )?;
        assert_eq!(parsed.cdr_days, Some(365));
        assert_eq!(parsed.recording_days, Some(90));
        assert_eq!(parsed.voicemail_days, Some(180));
        assert_eq!(parsed.sweep_interval_secs, 3600);
        assert!(parsed.validate().is_ok());
        assert!(parsed.any_enabled());

        assert!(toml::from_str::<RetentionConfig>("cdr_days = -1").is_err());

        let disabled = RetentionConfig::default();
        assert!(!disabled.any_enabled());
        assert!(disabled.validate().is_ok());

        let zero_interval = RetentionConfig {
            cdr_days: Some(30),
            sweep_interval_secs: 0,
            ..Default::default()
        };
        assert!(zero_interval.validate().is_err());

        let all_zero = RetentionConfig {
            cdr_days: Some(0),
            recording_days: Some(0),
            ..Default::default()
        };
        assert!(!all_zero.any_enabled());
        assert!(all_zero.validate().is_ok());

        assert_eq!(RetentionConfig::effective_days(Some(0)), None);
        assert_eq!(RetentionConfig::effective_days(None), None);
        assert_eq!(RetentionConfig::effective_days(Some(7)), Some(7));
        Ok(())
    }

    #[test]
    fn classifies_artifacts_by_name() {
        assert_eq!(classify_artifact(Path::new("/r/a_01_full.wav")), ArtifactKind::Recording);
        assert_eq!(
            classify_artifact(Path::new("/r/a_02_voicemail.wav")),
            ArtifactKind::Voicemail
        );
        assert_eq!(
            classify_artifact(Path::new("/r/call.transcript.json")),
            ArtifactKind::Transcript
        );
        assert_eq!(
            classify_artifact(Path::new("/r/call.summary.json")),
            ArtifactKind::Summary
        );
        assert_eq!(
            classify_artifact(Path::new("/r/.upload_failed.a.wav")),
            ArtifactKind::Ignored
        );
        assert_eq!(classify_artifact(Path::new("/r/notes.txt")), ArtifactKind::Ignored);
    }

    #[tokio::test]
    async fn sweep_deletes_expired_files_by_type_and_skips_pending_uploads() -> anyhow::Result<()> {
        let dir = test_dir("files")?;
        let rec_root = dir.join("recordings");
        std::fs::create_dir_all(&rec_root)?;

        let old_recording = write_aged(&rec_root, "20260101/s1_01_full.wav", 40)?;
        let recent_recording = write_aged(&rec_root, "20260101/s2_01_full.wav", 2)?;
        let old_voicemail = write_aged(&rec_root, "20260101/s3_01_voicemail.wav", 100)?;
        let pending = write_aged(&rec_root, "20260101/s4_01_full.wav", 40)?;
        std::fs::write(rec_root.join("20260101/.upload_failed.s4_01_full.wav"), b"marker")?;
        let old_transcript = write_aged(&rec_root, "20260101/s1.transcript.json", 40)?;
        let recent_transcript = write_aged(&rec_root, "20260101/s2.transcript.json", 1)?;
        let old_summary = write_aged(&rec_root, "20260101/s1.summary.json", 40)?;
        let hidden = write_aged(&rec_root, "20260101/.hidden.wav", 400)?;

        let config = RetentionConfig {
            cdr_days: None,
            recording_days: Some(30),
            transcript_days: Some(10),
            summary_days: Some(10),
            voicemail_days: Some(30),
            sweep_interval_secs: 3600,
        };
        let db = test_db().await?;
        let roots = RetentionRoots {
            recording_root: Some(rec_root.clone()),
            cdr_root: None,
        };
        let summary = sweep_retention(&db, &config, &roots, Utc::now()).await?;

        assert!(!old_recording.exists(), "expired recording must be deleted");
        assert!(recent_recording.exists(), "recent recording must be kept");
        assert!(!old_voicemail.exists(), "expired voicemail must be deleted");
        assert!(pending.exists(), "pending upload must be kept");
        assert!(!old_transcript.exists(), "expired transcript must be deleted");
        assert!(recent_transcript.exists(), "recent transcript must be kept");
        assert!(!old_summary.exists(), "expired summary must be deleted");
        assert!(hidden.exists(), "hidden files must be ignored");
        assert_eq!(summary.files.recordings_deleted, 1);
        assert_eq!(summary.files.voicemails_deleted, 1);
        assert_eq!(summary.files.transcripts_deleted, 1);
        assert_eq!(summary.files.summaries_deleted, 1);
        assert_eq!(summary.files.skipped_pending_upload, 1);
        assert_eq!(summary.files.errors, 0);
        assert!(summary.files.bytes_reclaimed > 0);

        // Re-running is idempotent: only the pending upload remains as skipped.
        let second = sweep_retention(&db, &config, &roots, Utc::now()).await?;
        assert_eq!(second.files.total_deleted(), 0);
        assert_eq!(second.files.skipped_pending_upload, 1);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn cdr_retention_prefers_policy_then_default_and_protects_legal_hold_files()
    -> anyhow::Result<()> {
        let db = test_db().await?;
        let now = Utc::now();
        let dir = test_dir("cdr")?;
        let rec_root = dir.join("recordings");
        std::fs::create_dir_all(&rec_root)?;

        // Tenant 2: 10-day policy. Tenant 3: legal hold. Tenant 4: no policy
        // row (gets the configured default cdr_days).
        insert_policy(&db, 2, 10, false).await?;
        insert_policy(&db, 3, 10, true).await?;

        let held_file = write_aged(&rec_root, "held_01_full.wav", 40)?;
        let free_file = write_aged(&rec_root, "free_01_full.wav", 40)?;

        insert_cdr(&db, 2, "call-t2-old", now - Duration::days(20), None).await?;
        insert_cdr(&db, 2, "call-t2-new", now - Duration::days(2), None).await?;
        insert_cdr(
            &db,
            3,
            "call-t3-held",
            now - Duration::days(20),
            Some(&held_file.to_string_lossy()),
        )
        .await?;
        insert_cdr(&db, 4, "call-t4-old", now - Duration::days(40), None).await?;
        insert_cdr(&db, 4, "call-t4-new", now - Duration::days(5), None).await?;

        let config = RetentionConfig {
            cdr_days: Some(30),
            recording_days: Some(30),
            transcript_days: None,
            summary_days: None,
            voicemail_days: None,
            sweep_interval_secs: 3600,
        };
        let roots = RetentionRoots {
            recording_root: Some(rec_root.clone()),
            cdr_root: None,
        };
        let summary = sweep_retention(&db, &config, &roots, now).await?;
        let Some(cdr) = summary.cdr.as_ref() else {
            anyhow::bail!("cdr summary must be present");
        };
        assert_eq!(cdr.held, vec![3]);
        assert!(cdr.deleted.contains(&(2, 1)), "policy tenant 2 purges one row: {:?}", cdr.deleted);
        assert!(cdr.deleted.contains(&(4, 1)), "default tenant 4 purges one row: {:?}", cdr.deleted);

        let remaining: Vec<String> = CallRecordEntity::find()
            .all(&db)
            .await?
            .into_iter()
            .map(|row| row.call_id)
            .collect();
        assert_eq!(remaining.len(), 3, "remaining rows: {remaining:?}");
        assert!(remaining.contains(&"call-t2-new".to_string()));
        assert!(remaining.contains(&"call-t3-held".to_string()));
        assert!(remaining.contains(&"call-t4-new".to_string()));

        assert!(held_file.exists(), "file referenced by a legal-hold CDR must survive");
        assert!(!free_file.exists(), "unreferenced expired recording must be deleted");
        assert_eq!(summary.files.skipped_protected, 1);
        assert_eq!(summary.files.recordings_deleted, 1);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn worker_sweeps_periodically_and_stops_on_cancel() -> anyhow::Result<()> {
        let dir = test_dir("worker")?;
        let rec_root = dir.join("recordings");
        std::fs::create_dir_all(&rec_root)?;
        let old = write_aged(&rec_root, "20260101/w1_01_full.wav", 40)?;
        let config = RetentionConfig {
            cdr_days: None,
            recording_days: Some(30),
            transcript_days: None,
            summary_days: None,
            voicemail_days: None,
            sweep_interval_secs: 1,
        };
        let db = test_db().await?;
        let roots = RetentionRoots {
            recording_root: Some(rec_root.clone()),
            cdr_root: None,
        };
        let token = CancellationToken::new();
        spawn_retention_worker(db, config, roots, token.clone());

        let mut removed = false;
        for _ in 0..100 {
            if !old.exists() {
                removed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(removed, "worker must delete expired files on its first tick");

        let next = write_aged(&rec_root, "20260101/w2_01_full.wav", 40)?;
        token.cancel();
        let deleted_after_cancel =
            tokio::time::timeout(std::time::Duration::from_millis(1300), async {
                loop {
                    if !next.exists() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            })
            .await;
        assert!(
            deleted_after_cancel.is_err(),
            "canceled worker must stop sweeping"
        );
        assert!(next.exists());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn worker_is_noop_when_disabled_or_interval_zero() -> anyhow::Result<()> {
        let dir = test_dir("worker-off")?;
        let rec_root = dir.join("recordings");
        std::fs::create_dir_all(&rec_root)?;
        let old = write_aged(&rec_root, "20260101/w3_01_full.wav", 40)?;
        let db = test_db().await?;
        let roots = RetentionRoots {
            recording_root: Some(rec_root.clone()),
            cdr_root: None,
        };
        spawn_retention_worker(
            db.clone(),
            RetentionConfig::default(),
            roots.clone(),
            CancellationToken::new(),
        );
        spawn_retention_worker(
            db,
            RetentionConfig {
                recording_days: Some(30),
                sweep_interval_secs: 0,
                ..Default::default()
            },
            roots,
            CancellationToken::new(),
        );
        tokio::task::yield_now().await;
        assert!(old.exists(), "disabled/zero-interval worker must not sweep");

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
