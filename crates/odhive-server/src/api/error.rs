//! API errors: a status code plus a JSON body `{ "error": <code>, "message": <text> }`.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use odhive_core::config::ConfigError;
use odhive_core::container::ContainerError;
use odhive_core::db::archive::ArchiveError;
use odhive_core::db::{
    BackupError, CreateError, DeleteError, DuplicateError, MakeSafeError, RestoreError,
    SnapshotError,
};
use odhive_core::feature::manage::ManageError;
use odhive_core::feature::repo::GitError;
use odhive_core::feature::switch::SwitchError;
use odhive_core::launch::LaunchError;
use odhive_core::manager::ManagerError;
use odhive_core::pgsource::PgSourceError;
use odhive_core::pidfile::PidFileError;
use odhive_core::preset::import::ImportError;
use odhive_core::project::ProjectError;
use odhive_core::requirements::RequirementsError;
use odhive_core::schema::SchemaError;
use odhive_core::setup::SetupError;
use odhive_core::sources::SourceError;
use odhive_core::testrun::{RerunError, ResolveError, ScopeError, StoreError};
use serde::Serialize;
use utoipa::ToSchema;

/// Body of every error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, ToSchema)]
pub struct ErrorBody {
    /// Stable machine-readable code, e.g. `unknown_project`.
    #[schema(example = "unknown_project")]
    pub error: String,
    /// Human-readable explanation.
    pub message: String,
}

/// An error returned by an API handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// HTTP status.
    pub status: StatusCode,
    /// Stable code, see [`ErrorBody::error`].
    pub code: &'static str,
    /// Explanation.
    pub message: String,
}

impl ApiError {
    /// An error with `status`, `code` and `message`.
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    /// `400 Bad Request`.
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    /// `404 Not Found`.
    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, message)
    }

    /// `409 Conflict`.
    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    /// `422 Unprocessable Entity`.
    pub fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
    }

    /// `500 Internal Server Error`.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }

    /// `413 Payload Too Large` for a body over `limit` bytes.
    pub fn body_too_large(limit: u64) -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
            format!("request bodies are limited to {limit} bytes"),
        )
    }

    /// The JSON body, without the status.
    #[must_use]
    pub fn body(&self) -> ErrorBody {
        ErrorBody {
            error: self.code.to_owned(),
            message: self.message.clone(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if self.status.is_server_error() {
            tracing::error!(code = self.code, "{}", self.message);
        }
        (self.status, Json(self.body())).into_response()
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        // A chunked body cut at the `DefaultBodyLimit`.
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            return Self::new(e.status(), "body_too_large", e.body_text());
        }
        Self::new(e.status(), "bad_body", e.body_text())
    }
}

impl From<QueryRejection> for ApiError {
    fn from(e: QueryRejection) -> Self {
        Self::bad_request("bad_query", e.body_text())
    }
}

impl From<PathRejection> for ApiError {
    fn from(e: PathRejection) -> Self {
        Self::bad_request("bad_path", e.body_text())
    }
}

impl From<ConfigError> for ApiError {
    fn from(e: ConfigError) -> Self {
        Self::internal(e.to_string())
    }
}

impl From<PidFileError> for ApiError {
    fn from(e: PidFileError) -> Self {
        Self::internal(e.to_string())
    }
}

impl From<SchemaError> for ApiError {
    fn from(e: SchemaError) -> Self {
        Self::invalid("bad_source", e.to_string())
    }
}

impl From<ProjectError> for ApiError {
    fn from(e: ProjectError) -> Self {
        let msg = e.to_string();
        match e {
            ProjectError::Io { .. } | ProjectError::Serialize(_) => Self::internal(msg),
            _ => Self::invalid("invalid_project", msg),
        }
    }
}

impl From<ImportError> for ApiError {
    fn from(e: ImportError) -> Self {
        let msg = e.to_string();
        match e {
            ImportError::Preset(_) => Self::invalid("preset_refused", msg),
            ImportError::GitNotFound(_) => Self::conflict("git_missing", msg),
            ImportError::GitFailed { .. } => Self::conflict("git_failed", msg),
            ImportError::NoPython(_) => Self::conflict("python_missing", msg),
            ImportError::Project(e) => e.into(),
            ImportError::Io { .. } => Self::internal(msg),
        }
    }
}

impl From<SourceError> for ApiError {
    fn from(e: SourceError) -> Self {
        let msg = e.to_string();
        match e {
            SourceError::NotADirectory(_)
            | SourceError::NotCommunity(_)
            | SourceError::NotEnterprise(_)
            | SourceError::Version(_)
            | SourceError::VersionMismatch { .. } => Self::invalid("bad_source", msg),
            SourceError::UnknownSource(_) => Self::not_found("unknown_source", msg),
            SourceError::AlreadyExists(_) => Self::conflict("exists", msg),
            SourceError::GitNotFound(_) => Self::invalid("git_missing", msg),
            SourceError::GitFailed { .. } => Self::new(StatusCode::BAD_GATEWAY, "git_failed", msg),
            _ => Self::internal(msg),
        }
    }
}

impl From<SetupError> for ApiError {
    fn from(e: SetupError) -> Self {
        let msg = e.to_string();
        match e {
            SetupError::Name(_) => Self::bad_request("invalid_name", msg),
            SetupError::AlreadyRegistered(_) | SetupError::Exists(_) => {
                Self::conflict("exists", msg)
            }
            SetupError::UnknownSource { .. } => Self::not_found("unknown_source", msg),
            SetupError::BadAddonsPath(_) => Self::invalid("bad_addons_path", msg),
            SetupError::Source(e) => e.into(),
            SetupError::Project(e) => e.into(),
            SetupError::Python(_) | SetupError::PythonTooOld { .. } | SetupError::Pick(_) => {
                Self::invalid("python", msg)
            }
            SetupError::NotInContainer(_) => Self::conflict("not_in_container", msg),
            SetupError::NoOdooImage(_) => Self::invalid("no_odoo_image", msg),
            SetupError::Container(e) => e.into(),
            SetupError::BrokenVenv(_) => Self::conflict("broken_venv", msg),
            SetupError::Venv(_) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, "venv_failed", msg),
            // Odoo in a container: the engine's own codes (off, unavailable…).
            SetupError::Requirements(RequirementsError::Container(e)) => e.into(),
            SetupError::Requirements(_) => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "requirements_failed",
                msg,
            ),
            SetupError::Io { .. } => Self::internal(msg),
        }
    }
}

impl From<ManagerError> for ApiError {
    fn from(e: ManagerError) -> Self {
        let msg = e.to_string();
        match e {
            ManagerError::NotRunning(_) => Self::conflict("not_running", msg),
            ManagerError::AlreadyRunning(_) => Self::conflict("already_running", msg),
            ManagerError::Busy(_) => Self::conflict("busy", msg),
            ManagerError::UnknownInstance { .. } => Self::not_found("unknown_instance", msg),
            ManagerError::DatabaseInUse { .. } => Self::conflict("database_in_use", msg),
            ManagerError::NoPlan(_) => Self::conflict("no_plan", msg),
            ManagerError::Project(e) => e.into(),
            ManagerError::Ports(_) => Self::conflict("ports_unavailable", msg),
            ManagerError::NoPendingFix(_) => Self::conflict("no_pending_fix", msg),
            ManagerError::FixRefused { .. } => Self::conflict("fix_refused", msg),
            ManagerError::Fixing(_) => Self::conflict("fixing", msg),
            ManagerError::Supervisor(_) | ManagerError::PidFile(_) => Self::internal(msg),
        }
    }
}

impl From<LaunchError> for ApiError {
    fn from(e: LaunchError) -> Self {
        let msg = e.to_string();
        match e {
            LaunchError::BadTarget(_) | LaunchError::Name(_) => {
                Self::bad_request("invalid_name", msg)
            }
            LaunchError::UnknownProject(_) => Self::not_found("unknown_project", msg),
            LaunchError::UnknownInstance { .. } => Self::not_found("unknown_instance", msg),
            LaunchError::NameMismatch { .. } => Self::conflict("project_mismatch", msg),
            LaunchError::NoVenv(..) | LaunchError::NoContainerVenv(_) => {
                Self::conflict("no_venv", msg)
            }
            LaunchError::Container(e) => e.into(),
            LaunchError::NoOdooBin(_) => Self::conflict("source_missing", msg),
            LaunchError::Project(e) => e.into(),
            LaunchError::Manager(e) => e.into(),
            LaunchError::Schema(e) => e.into(),
            LaunchError::Postgres(e) => e.into(),
            LaunchError::Feature(_) => Self::conflict("feature_state", msg),
            LaunchError::Conf(_) | LaunchError::PidFile(_) | LaunchError::Io { .. } => {
                Self::internal(msg)
            }
        }
    }
}

impl From<ContainerError> for ApiError {
    fn from(e: ContainerError) -> Self {
        let msg = e.to_string();
        match e {
            ContainerError::Disabled => Self::conflict(
                "containers_off",
                "PostgreSQL in a container is turned off; turn it on under This machine",
            ),
            ContainerError::NoSocket { .. }
            | ContainerError::PermissionDenied { .. }
            | ContainerError::NotRunning { .. }
            | ContainerError::Http(_) => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable", msg)
            }
            ContainerError::NotFound(_) | ContainerError::OdooNotFound(_) => {
                Self::not_found("unknown_container", msg)
            }
            ContainerError::NotOurs(_) => Self::conflict("not_ours", msg),
            ContainerError::Invalid(_) => Self::invalid("invalid_container", msg),
            ContainerError::Api { .. } | ContainerError::BadResponse(_) => {
                Self::new(StatusCode::BAD_GATEWAY, "engine_error", msg)
            }
            ContainerError::Io { .. } => Self::internal(msg),
        }
    }
}

impl From<PgSourceError> for ApiError {
    fn from(e: PgSourceError) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "postgres_unavailable",
            e.to_string(),
        )
    }
}

impl From<CreateError> for ApiError {
    fn from(e: CreateError) -> Self {
        let msg = e.to_string();
        match e {
            CreateError::Name(_) => Self::bad_request("invalid_name", msg),
            CreateError::Invalid { .. } => Self::bad_request("invalid_request", msg),
            CreateError::Exists(_) => Self::conflict("database_exists", msg),
            CreateError::Server(_) => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "postgres_unavailable", msg)
            }
            CreateError::Spawn { .. } => Self::internal(msg),
            CreateError::Failed { .. } => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "create_failed", msg)
            }
        }
    }
}

impl From<DeleteError> for ApiError {
    fn from(e: DeleteError) -> Self {
        let msg = e.to_string();
        match e {
            DeleteError::Name(_) => Self::bad_request("invalid_name", msg),
            DeleteError::NotFound(_) => Self::not_found("database_not_found", msg),
            DeleteError::NotConfirmed(_) => Self::bad_request("not_confirmed", msg),
            DeleteError::InUse { .. } => Self::conflict("database_in_use", msg),
            DeleteError::Server(_) => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "postgres_unavailable", msg)
            }
            DeleteError::Failed { .. } | DeleteError::Filestore { .. } => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "delete_failed", msg)
            }
        }
    }
}

impl From<MakeSafeError> for ApiError {
    fn from(e: MakeSafeError) -> Self {
        let msg = e.to_string();
        match e {
            MakeSafeError::Name(_) => Self::bad_request("invalid_name", msg),
            MakeSafeError::NotFound(_) => Self::not_found("database_not_found", msg),
            MakeSafeError::InUse { .. } => Self::conflict("database_in_use", msg),
            MakeSafeError::Server(_) => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "postgres_unavailable", msg)
            }
            MakeSafeError::Snapshot(inner) => {
                let mut api = Self::from(inner);
                api.message = msg;
                api
            }
            MakeSafeError::Plan(_)
            | MakeSafeError::Spawn { .. }
            | MakeSafeError::Neutralize { .. } => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "make_safe_failed", msg)
            }
            MakeSafeError::Safety { .. } => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "safety_failed", msg)
            }
        }
    }
}

impl From<DuplicateError> for ApiError {
    fn from(e: DuplicateError) -> Self {
        let msg = e.to_string();
        match e {
            DuplicateError::Name(_) => Self::bad_request("invalid_name", msg),
            DuplicateError::Request(e) => e.into(),
            DuplicateError::SameName(_) => Self::bad_request("invalid_request", msg),
            DuplicateError::NotFound(_) => Self::not_found("database_not_found", msg),
            DuplicateError::Exists(_) => Self::conflict("database_exists", msg),
            DuplicateError::FilestoreExists(_) => Self::conflict("filestore_exists", msg),
            DuplicateError::InUse { .. } => Self::conflict("database_in_use", msg),
            DuplicateError::Server(_) => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "postgres_unavailable", msg)
            }
            DuplicateError::Spawn { .. } | DuplicateError::Failed { .. } => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "duplicate_failed", msg)
            }
            DuplicateError::Safety(_) => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "safety_failed", msg)
            }
        }
    }
}

impl From<SnapshotError> for ApiError {
    fn from(e: SnapshotError) -> Self {
        let msg = e.to_string();
        match e {
            SnapshotError::Name(_) => Self::bad_request("invalid_name", msg),
            SnapshotError::InvalidName(_) => Self::bad_request("invalid_snapshot_name", msg),
            SnapshotError::TooLong(_) => Self::bad_request("name_too_long", msg),
            SnapshotError::NotFound(_) => Self::not_found("database_not_found", msg),
            SnapshotError::SnapshotNotFound(_) => Self::not_found("snapshot_not_found", msg),
            SnapshotError::Exists(_) => Self::conflict("snapshot_exists", msg),
            SnapshotError::InUse { .. } => Self::conflict("database_in_use", msg),
            SnapshotError::Server(_) | SnapshotError::Container(_) => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "postgres_unavailable", msg)
            }
            SnapshotError::Spawn { .. }
            | SnapshotError::Failed { .. }
            | SnapshotError::Io { .. } => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "snapshot_failed", msg)
            }
        }
    }
}

impl From<BackupError> for ApiError {
    fn from(e: BackupError) -> Self {
        let msg = e.to_string();
        match e {
            BackupError::Name(_) => Self::bad_request("invalid_name", msg),
            BackupError::NotFound(_) => Self::not_found("database_not_found", msg),
            BackupError::InvalidFile(_) => Self::bad_request("invalid_backup_name", msg),
            BackupError::FileNotFound(_) => Self::not_found("backup_not_found", msg),
            BackupError::FileExists(_) => Self::conflict("backup_exists", msg),
            BackupError::ZipNeedsLocalClient { .. } => {
                Self::conflict("zip_needs_local_client", msg)
            }
            BackupError::ZipNeedsHostOdoo => Self::conflict("zip_needs_host_odoo", msg),
            BackupError::Server(_) | BackupError::Container(_) => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "postgres_unavailable", msg)
            }
            BackupError::Spawn { .. } | BackupError::Failed { .. } | BackupError::Io { .. } => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "backup_failed", msg)
            }
        }
    }
}

impl From<RestoreError> for ApiError {
    fn from(e: RestoreError) -> Self {
        let msg = e.to_string();
        match e {
            RestoreError::Request(e) => e.into(),
            RestoreError::Exists(_) => Self::conflict("database_exists", msg),
            RestoreError::FilestoreExists(_) => Self::conflict("filestore_exists", msg),
            RestoreError::Server(_) | RestoreError::Container(_) => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "postgres_unavailable", msg)
            }
            RestoreError::MissingTool { .. } => Self::conflict("pg_tools_missing", msg),
            RestoreError::PsqlTooOld { .. } => Self::conflict("psql_too_old", msg),
            RestoreError::VersionMismatch { .. } => Self::conflict("version_mismatch", msg),
            RestoreError::Archive(e) => e.into(),
            RestoreError::NotOdoo => Self::bad_request("invalid_dump", msg),
            RestoreError::NotNeutralized
            | RestoreError::Spawn { .. }
            | RestoreError::Failed { .. }
            | RestoreError::Io { .. } => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "restore_failed", msg)
            }
            RestoreError::Safety(_) => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "safety_failed", msg)
            }
        }
    }
}

impl From<ArchiveError> for ApiError {
    fn from(e: ArchiveError) -> Self {
        let msg = e.to_string();
        match e {
            ArchiveError::Empty
            | ArchiveError::Compressed(_)
            | ArchiveError::Unknown
            | ArchiveError::NoDump
            | ArchiveError::Zip(_) => Self::bad_request("invalid_dump", msg),
            ArchiveError::Unsafe { .. }
            | ArchiveError::TooManyEntries(_)
            | ArchiveError::TooLarge(_)
            | ArchiveError::Bomb { .. } => Self::bad_request("unsafe_archive", msg),
            ArchiveError::Io { .. } | ArchiveError::Cancelled => Self::internal(msg),
        }
    }
}

impl From<ScopeError> for ApiError {
    fn from(e: ScopeError) -> Self {
        let msg = e.to_string();
        match e {
            ScopeError::Spec(_) => Self::bad_request("invalid_tags", msg),
            ScopeError::NoModule => Self::bad_request("no_module", msg),
            ScopeError::TooMany => Self::bad_request("too_many_modules", msg),
            ScopeError::NotModuleName(_) => Self::bad_request("invalid_module", msg),
            ScopeError::UnknownModule(_) => Self::bad_request("unknown_modules", msg),
            ScopeError::Unusable { .. } => Self::bad_request("module_unusable", msg),
            ScopeError::NeedsRun | ScopeError::NeedsChanges => {
                Self::bad_request("invalid_scope", msg)
            }
            ScopeError::NothingChanged(_) => Self::conflict("nothing_changed", msg),
        }
    }
}

impl From<ResolveError> for ApiError {
    fn from(e: ResolveError) -> Self {
        let msg = e.to_string();
        match e {
            ResolveError::Scope(e) => e.into(),
            ResolveError::Store(e) => e.into(),
            ResolveError::NoRun => Self::conflict("no_test_run", msg),
            ResolveError::Rerun {
                error: RerunError::NothingFailed,
                ..
            } => Self::conflict("nothing_failed", msg),
            ResolveError::Rerun { .. } => Self::conflict("nothing_to_rerun", msg),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        let msg = e.to_string();
        match e {
            StoreError::BadId(_) => Self::bad_request("invalid_run_id", msg),
            StoreError::NotFound(_) => Self::not_found("test_run_not_found", msg),
            StoreError::Io { .. } | StoreError::Record { .. } | StoreError::Random(_) => {
                Self::internal(msg)
            }
        }
    }
}

impl From<GitError> for ApiError {
    fn from(e: GitError) -> Self {
        let msg = e.to_string();
        match e {
            GitError::Refused(_) => Self::bad_request("invalid_name", msg),
            GitError::NotFound(_) => Self::conflict("git_missing", msg),
            GitError::NotARepo(_) => Self::conflict("not_a_repo", msg),
            GitError::Io(_)
            | GitError::Timeout(_)
            | GitError::Failed { .. }
            | GitError::TooLarge
            | GitError::Unexpected(_) => Self::conflict("git_failed", msg),
        }
    }
}

impl From<ManageError> for ApiError {
    fn from(e: ManageError) -> Self {
        let msg = e.to_string();
        match e {
            ManageError::Feature(_) => Self::bad_request("invalid_name", msg),
            ManageError::Git(e) => e.into(),
            ManageError::Unknown(_) => Self::not_found("feature_not_found", msg),
            ManageError::NoInstance(_) => Self::not_found("unknown_instance", msg),
            ManageError::Exists(_) | ManageError::BranchExists { .. } => {
                Self::conflict("feature_exists", msg)
            }
            ManageError::NotARepo(_) => Self::conflict("not_a_repo", msg),
            ManageError::Detached { .. } => Self::conflict("detached_head", msg),
            ManageError::NoBranch { .. } => Self::conflict("no_branch", msg),
            ManageError::Dirty(_) => Self::conflict("uncommitted_changes", msg),
            ManageError::Stashed { .. } | ManageError::TooManyStashes => {
                Self::conflict("stash_pending", msg)
            }
            ManageError::NotMerged { .. } => Self::conflict("not_merged", msg),
            ManageError::Current(_) => Self::conflict("feature_current", msg),
            ManageError::NoCurrent | ManageError::NotCurrent(_) => {
                Self::conflict("feature_not_current", msg)
            }
            ManageError::OffBranch { .. } => Self::conflict("off_branch", msg),
            ManageError::Failed { .. } => Self::conflict("switch_failed", msg),
            ManageError::SameDatabase(_) => Self::bad_request("same_database", msg),
            ManageError::State { .. } => Self::conflict("feature_state", msg),
        }
    }
}

impl From<SwitchError> for ApiError {
    fn from(e: SwitchError) -> Self {
        let msg = e.to_string();
        match e {
            SwitchError::Manage(e) => e.into(),
            SwitchError::Same { .. } => Self::conflict("feature_current", msg),
            SwitchError::Stop(_) => Self::conflict("stop_failed", msg),
            SwitchError::Snapshot { .. } => Self::conflict("snapshot_failed", msg),
            SwitchError::RolledBack { .. } => Self::conflict("switch_rolled_back", msg),
        }
    }
}

/// What API handlers return.
pub(crate) type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_of_odoo_in_a_container_reports_the_engines_own_codes() {
        let off: ApiError =
            SetupError::Requirements(RequirementsError::Container(ContainerError::Disabled)).into();
        assert_eq!(
            (off.status, off.code),
            (StatusCode::CONFLICT, "containers_off")
        );
        let failed: ApiError = SetupError::Requirements(RequirementsError::ContainerFailed {
            tool: "pip install (container)".into(),
            code: 1,
            output: "no such package".into(),
        })
        .into();
        assert_eq!(failed.code, "requirements_failed");
        assert!(failed.message.contains("no such package"));
        let python: ApiError = SetupError::Project(ProjectError::PythonInContainer).into();
        assert!(python.status.is_client_error(), "{python:?}");
    }

    #[test]
    fn feature_switch_errors_keep_their_own_codes() {
        let cases: [(ApiError, StatusCode, &str); 5] = [
            (
                SwitchError::Manage(ManageError::Unknown("x".into())).into(),
                StatusCode::NOT_FOUND,
                "feature_not_found",
            ),
            (
                ManageError::Dirty(Vec::new()).into(),
                StatusCode::CONFLICT,
                "uncommitted_changes",
            ),
            (
                SwitchError::Same { name: None }.into(),
                StatusCode::CONFLICT,
                "feature_current",
            ),
            (
                SwitchError::RolledBack {
                    error: "boom".into(),
                    branch: "main".into(),
                    left: vec!["instance main: down".into()],
                }
                .into(),
                StatusCode::CONFLICT,
                "switch_rolled_back",
            ),
            (
                GitError::NotFound("git".into()).into(),
                StatusCode::CONFLICT,
                "git_missing",
            ),
        ];
        for (e, status, code) in cases {
            assert_eq!((e.status, e.code), (status, code), "{e:?}");
        }
        let back: ApiError = SwitchError::RolledBack {
            error: "boom".into(),
            branch: "main".into(),
            left: vec!["instance main: down".into()],
        }
        .into();
        assert!(back.message.contains("instance main: down"), "{back:?}");
    }
}
