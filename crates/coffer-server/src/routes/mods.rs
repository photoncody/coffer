//! Mods: admins upload archives for a game, or have them downloaded from
//! Nexus Mods; players' clients download them.

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use coffer_core::api::{LaunchSpec, ModInfo, NexusRef, clean_relative_path, mod_folder_name};
use coffer_core::filename::ArchiveFormat;
use futures_util::{Stream, StreamExt, TryStreamExt};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::games::visible_game;
use crate::auth::{AdminUser, CurrentUser};
use crate::error::{AppError, AppResult};
use crate::nexus::{Import, Nexus, NexusMod, parse_link};
use crate::state::AppState;
use crate::util::now;

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    game_id: i64,
    name: String,
    version: Option<String>,
    description: Option<String>,
    target_dir: String,
    strip_top_folder: bool,
    file_name: Option<String>,
    format: Option<String>,
    size_bytes: i64,
    sha256: Option<String>,
    revision: i64,
    created_at: i64,
    updated_at: i64,
    launch_exe: Option<String>,
    launch_args: String,
    launch_working_dir: String,
    author: Option<String>,
    use_game_folder: bool,
    nexus_domain: Option<String>,
    nexus_mod_id: Option<i64>,
    /// The game's settings.
    mods_dir: String,
    mods_own_folder: bool,
}

impl From<Row> for ModInfo {
    fn from(r: Row) -> Self {
        let own_folder = (r.use_game_folder && r.mods_own_folder).then(|| mod_folder_name(&r.name));
        let nexus = r.nexus_domain.zip(r.nexus_mod_id).map(|(domain, mod_id)| NexusRef { domain, mod_id });
        ModInfo {
            id: r.id,
            game_id: r.game_id,
            name: r.name,
            version: r.version,
            description: r.description,
            target_dir: if r.use_game_folder { r.mods_dir } else { r.target_dir },
            // The top folder is the mod's own one then.
            strip_top_folder: r.strip_top_folder && own_folder.is_none(),
            own_folder,
            use_game_folder: r.use_game_folder,
            author: r.author,
            nexus_url: nexus.as_ref().map(NexusRef::url),
            nexus,
            file_name: r.file_name,
            format: r.format.as_deref().and_then(ArchiveFormat::parse),
            size_bytes: r.size_bytes,
            sha256: r.sha256,
            revision: r.revision,
            created_at: r.created_at,
            updated_at: r.updated_at,
            launch: r.launch_exe.map(|exe| LaunchSpec { exe, args: r.launch_args, working_dir: r.launch_working_dir }),
        }
    }
}

const SELECT: &str = "SELECT m.id, m.game_id, m.name, m.version, m.description, m.target_dir, m.strip_top_folder, \
    m.file_name, m.format, m.size_bytes, m.sha256, m.revision, m.created_at, m.updated_at, m.launch_exe, \
    m.launch_args, m.launch_working_dir, m.author, m.use_game_folder, m.nexus_domain, m.nexus_mod_id, \
    g.mods_dir, g.mods_own_folder FROM mods m JOIN games g ON g.id = m.game_id";

async fn load(state: &AppState, game_id: i64, mod_id: i64) -> AppResult<ModInfo> {
    let row: Option<Row> = sqlx::query_as(&format!("{SELECT} WHERE m.id = ? AND m.game_id = ?"))
        .bind(mod_id)
        .bind(game_id)
        .fetch_optional(&state.db)
        .await?;
    Ok(row.ok_or(AppError::NotFound)?.into())
}

fn archive_path(state: &AppState, m: &ModInfo) -> Option<std::path::PathBuf> {
    Some(state.config.data_path.join("mods").join(format!("{}.{}", m.id, m.format?.extension())))
}

/// Mods with an uploaded archive; admins also see ones still waiting for it.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Json<Vec<ModInfo>>> {
    visible_game(&state, &user, id).await?;
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "{SELECT} WHERE m.game_id = ? AND (m.file_name IS NOT NULL OR ?) ORDER BY m.name COLLATE NOCASE"
    ))
    .bind(id)
    .bind(user.is_admin)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

pub async fn download(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, mod_id)): Path<(i64, i64)>,
    request: Request,
) -> AppResult<Response> {
    visible_game(&state, &user, id).await?;
    let m = load(&state, id, mod_id).await?;
    let path = archive_path(&state, &m).ok_or(AppError::NotFound)?;
    let Ok(response) = ServeFile::new(path).oneshot(request).await;
    let mut response = response.map(Body::new);
    if let Some(name) = &m.file_name {
        let ascii: String = name
            .chars()
            .map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' })
            .collect();
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{ascii}\"")) {
            response.headers_mut().insert(header::CONTENT_DISPOSITION, v);
        }
    }
    response.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

#[derive(Deserialize)]
pub struct ModFields {
    name: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    author: Option<String>,
    /// Goes into the game's mods folder instead of `target_dir`.
    #[serde(default)]
    use_game_folder: bool,
    #[serde(default)]
    target_dir: String,
    #[serde(default)]
    strip_top_folder: bool,
    /// The program the mod brings that starts the game; `None` or an empty
    /// path for none.
    #[serde(default)]
    launch: Option<LaunchSpec>,
    #[serde(default)]
    nexus: Option<NexusRef>,
}

fn clean(fields: ModFields) -> AppResult<ModFields> {
    let name = fields.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(AppError::BadRequest("the mod needs a name (at most 200 characters)".into()));
    }
    let target_dir = clean_relative_path(&fields.target_dir).ok_or_else(|| {
        AppError::BadRequest(
            "the folder must be inside the game's folder, e.g. Data/Mods (no .. or drive letters)".into(),
        )
    })?;
    if fields.nexus.as_ref().is_some_and(|n| !n.is_valid()) {
        return Err(AppError::BadRequest("that is not a mod on Nexus Mods".into()));
    }
    let launch = fields
        .launch
        .filter(|l| !l.exe.trim().is_empty())
        .map(|l| l.cleaned())
        .transpose()
        .map_err(AppError::BadRequest)?;
    let opt = |s: Option<String>| s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    Ok(ModFields {
        name,
        version: opt(fields.version),
        description: opt(fields.description),
        author: opt(fields.author),
        use_game_folder: fields.use_game_folder,
        target_dir,
        strip_top_folder: fields.strip_top_folder,
        launch,
        nexus: fields.nexus,
    })
}

impl ModFields {
    /// `launch_exe`, `launch_args`, `launch_working_dir` as stored.
    fn launch_columns(&self) -> (Option<String>, String, String) {
        match &self.launch {
            Some(l) => (Some(l.exe.clone()), l.args.clone(), l.working_dir.clone()),
            None => (None, String::new(), String::new()),
        }
    }
}

/// Remembers the game's name on Nexus Mods from the first mod linked to it,
/// so archives can be looked up there.
async fn learn_nexus_domain(state: &AppState, game_id: i64, nexus: Option<&NexusRef>) -> AppResult<()> {
    if let Some(nexus) = nexus {
        sqlx::query("UPDATE games SET nexus_domain = ? WHERE id = ? AND nexus_domain IS NULL")
            .bind(&nexus.domain)
            .bind(game_id)
            .execute(&state.db)
            .await?;
    }
    Ok(())
}

pub async fn create(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<i64>,
    Json(fields): Json<ModFields>,
) -> AppResult<(StatusCode, Json<ModInfo>)> {
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM games WHERE id = ?").bind(id).fetch_optional(&state.db).await?;
    exists.ok_or(AppError::NotFound)?;
    let f = clean(fields)?;
    let (launch_exe, launch_args, launch_working_dir) = f.launch_columns();
    let t = now();
    let mod_id = sqlx::query(
        "INSERT INTO mods (game_id, name, version, description, target_dir, strip_top_folder, launch_exe, \
         launch_args, launch_working_dir, author, use_game_folder, nexus_domain, nexus_mod_id, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(&f.name)
    .bind(&f.version)
    .bind(&f.description)
    .bind(&f.target_dir)
    .bind(f.strip_top_folder)
    .bind(launch_exe)
    .bind(launch_args)
    .bind(launch_working_dir)
    .bind(&f.author)
    .bind(f.use_game_folder)
    .bind(f.nexus.as_ref().map(|n| &n.domain))
    .bind(f.nexus.as_ref().map(|n| n.mod_id))
    .bind(t)
    .bind(t)
    .execute(&state.db)
    .await?
    .last_insert_rowid();
    learn_nexus_domain(&state, id, f.nexus.as_ref()).await?;
    Ok((StatusCode::CREATED, Json(load(&state, id, mod_id).await?)))
}

pub async fn update(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, mod_id)): Path<(i64, i64)>,
    Json(fields): Json<ModFields>,
) -> AppResult<Json<ModInfo>> {
    let old = load(&state, id, mod_id).await?;
    let f = clean(fields)?;
    let (launch_exe, launch_args, launch_working_dir) = f.launch_columns();
    sqlx::query(
        "UPDATE mods SET name = ?, version = ?, description = ?, target_dir = ?, strip_top_folder = ?, \
         launch_exe = ?, launch_args = ?, launch_working_dir = ?, author = ?, use_game_folder = ?, \
         nexus_domain = ?, nexus_mod_id = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&f.name)
    .bind(&f.version)
    .bind(&f.description)
    .bind(&f.target_dir)
    .bind(f.strip_top_folder)
    .bind(launch_exe)
    .bind(launch_args)
    .bind(launch_working_dir)
    .bind(&f.author)
    .bind(f.use_game_folder)
    .bind(f.nexus.as_ref().map(|n| &n.domain))
    .bind(f.nexus.as_ref().map(|n| n.mod_id))
    .bind(now())
    .bind(mod_id)
    .execute(&state.db)
    .await?;
    learn_nexus_domain(&state, id, f.nexus.as_ref()).await?;
    let new = load(&state, id, mod_id).await?;
    // The same archive goes somewhere else now: clients that have the mod
    // must install it again.
    let place = |m: &ModInfo| (m.target_dir.clone(), m.strip_top_folder, m.own_folder.is_some());
    if new.file_name.is_none() || place(&old) == place(&new) {
        return Ok(Json(new));
    }
    sqlx::query("UPDATE mods SET revision = revision + 1 WHERE id = ?").bind(mod_id).execute(&state.db).await?;
    Ok(Json(load(&state, id, mod_id).await?))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    /// The archive's original file name; its extension decides the format.
    file_name: String,
}

/// The last part of a path, and the archive format its extension stands for.
fn archive_name(name: &str) -> AppResult<(String, ArchiveFormat)> {
    let name: String = name.rsplit(['/', '\\']).next().unwrap_or("").chars().take(255).collect();
    let format = ArchiveFormat::from_file_name(&name)
        .ok_or_else(|| AppError::BadRequest("mods must be .zip, .7z or .rar archives".into()))?;
    Ok((name, format))
}

fn mods_dir(state: &AppState) -> std::path::PathBuf {
    state.config.data_path.join("mods")
}

fn too_large(max: u64) -> AppError {
    AppError::PayloadTooLarge(format!("mods larger than {} MB are not accepted (COFFER_MOD_MAX_MB)", max / 1_048_576))
}

/// Writes an archive to `tmp`, giving its size and SHA-256.
async fn receive<E: std::fmt::Display>(
    mut stream: impl Stream<Item = Result<Bytes, E>> + Unpin,
    tmp: &std::path::Path,
    max: u64,
    mut progress: impl FnMut(u64),
) -> AppResult<(u64, String)> {
    let mut file = tokio::fs::File::create(tmp).await.map_err(anyhow::Error::from)?;
    let mut hasher = Sha256::new();
    let mut size: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| AppError::BadRequest(format!("the transfer was interrupted: {e}")))?;
        size += chunk.len() as u64;
        if size > max {
            return Err(too_large(max));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(anyhow::Error::from)?;
        progress(size);
    }
    file.flush().await.map_err(anyhow::Error::from)?;
    if size == 0 {
        return Err(AppError::BadRequest("the archive is empty".into()));
    }
    Ok((size, hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()))
}

/// Receives an archive, makes it the mod's (replacing an earlier one) and
/// bumps the revision. `tmp` is gone afterwards, whatever happens.
async fn store_archive<E: std::fmt::Display>(
    state: &AppState,
    (game_id, mod_id): (i64, i64),
    (file_name, format): (String, ArchiveFormat),
    stream: impl Stream<Item = Result<Bytes, E>> + Unpin,
    tmp: &std::path::Path,
    progress: impl FnMut(u64),
) -> AppResult<ModInfo> {
    let result = async {
        let (size, sha) = receive(stream, tmp, state.config.mod_max_bytes, progress).await?;
        if format == ArchiveFormat::Zip {
            let check = tmp.to_path_buf();
            let valid = tokio::task::spawn_blocking(move || {
                std::fs::File::open(&check)
                    .ok()
                    .and_then(|f| zip::ZipArchive::new(std::io::BufReader::new(f)).ok())
                    .is_some()
            })
            .await
            .unwrap_or(false);
            if !valid {
                return Err(AppError::BadRequest("the file is not a valid zip archive".into()));
            }
        }
        // Not loaded earlier: it may have been changed or deleted meanwhile.
        let old = load(state, game_id, mod_id).await?;
        let dest = mods_dir(state).join(format!("{mod_id}.{}", format.extension()));
        if let Some(previous) = archive_path(state, &old).filter(|p| *p != dest) {
            let _ = tokio::fs::remove_file(previous).await;
        }
        tokio::fs::rename(tmp, &dest).await.map_err(anyhow::Error::from)?;
        sqlx::query(
            "UPDATE mods SET file_name = ?, format = ?, size_bytes = ?, sha256 = ?, revision = revision + 1, \
             updated_at = ? WHERE id = ?",
        )
        .bind(&file_name)
        .bind(format.as_str())
        .bind(size as i64)
        .bind(&sha)
        .bind(now())
        .bind(mod_id)
        .execute(&state.db)
        .await?;
        tracing::info!(mod_id, game_id, file = %file_name, size, "mod archive stored");
        load(state, game_id, mod_id).await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(tmp).await;
    }
    result
}

/// Stores the mod's archive. The body is the raw archive.
pub async fn upload(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, mod_id)): Path<(i64, i64)>,
    Query(q): Query<UploadQuery>,
    request: Request,
) -> AppResult<Json<ModInfo>> {
    load(&state, id, mod_id).await?;
    let name = archive_name(&q.file_name)?;
    if state.mod_imports.running(mod_id) {
        return Err(AppError::BadRequest("this mod is being downloaded from Nexus Mods; wait for that first".into()));
    }
    let dir = mods_dir(&state);
    tokio::fs::create_dir_all(&dir).await.map_err(anyhow::Error::from)?;
    let tmp = dir.join(format!("{mod_id}.upload"));
    let stored =
        store_archive(&state, (id, mod_id), name, request.into_body().into_data_stream(), &tmp, |_| {}).await?;
    state.mod_imports.clear_error(mod_id);
    Ok(Json(stored))
}

fn nexus(state: &AppState) -> AppResult<&Nexus> {
    state
        .nexus
        .as_deref()
        .ok_or_else(|| AppError::BadRequest("Nexus Mods is not configured: set COFFER_NEXUS_API_KEY".into()))
}

/// One of these: the address of a mod, or the name or MD5 of an archive to
/// recognize.
#[derive(Deserialize)]
pub struct Lookup {
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    md5: Option<String>,
}

/// `POST /admin/games/{id}/mod-lookup`: a mod's details from Nexus Mods;
/// `null` when an archive isn't recognized.
pub async fn nexus_lookup(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
    Json(what): Json<Lookup>,
) -> AppResult<Json<Option<NexusMod>>> {
    let game = visible_game(&state, &admin, id).await?;
    let nexus = nexus(&state)?;
    if let Some(link) = &what.link {
        let link = parse_link(link).ok_or_else(|| {
            AppError::BadRequest(
                "that is not the address of a mod, e.g. https://www.nexusmods.com/x4foundations/mods/503".into(),
            )
        })?;
        return Ok(Json(Some(nexus.by_link(link).await?)));
    }
    let domain = game.nexus_domain.ok_or_else(|| {
        AppError::BadRequest("set the game's name on Nexus Mods in the mod settings to look up archives".into())
    })?;
    let mut found = None;
    if let Some(name) = &what.file_name {
        found = nexus.by_file_name(&domain, name).await?;
    }
    if found.is_none()
        && let Some(md5) = &what.md5
    {
        if md5.len() != 32 || !md5.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(AppError::BadRequest("that is not an MD5 hash".into()));
        }
        found = nexus.by_md5(&domain, &md5.to_lowercase()).await?;
    }
    Ok(Json(found))
}

#[derive(Deserialize)]
pub struct ImportRequest {
    file_id: i64,
    /// The `nxm://` link the file was looked up with, which allows the
    /// download without a Premium account.
    #[serde(default)]
    link: Option<String>,
}

/// `POST /admin/games/{id}/mods/{mod_id}/nexus`: downloads the mod's archive
/// from the page it is linked to. Answers once the download has started;
/// [`imports`] tells how far it is.
pub async fn nexus_import(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, mod_id)): Path<(i64, i64)>,
    Json(wanted): Json<ImportRequest>,
) -> AppResult<StatusCode> {
    let nexus = nexus(&state)?;
    let from = load(&state, id, mod_id)
        .await?
        .nexus
        .ok_or_else(|| AppError::BadRequest("the mod is not linked to a page on Nexus Mods".into()))?;
    let grant = wanted
        .link
        .as_deref()
        .and_then(parse_link)
        .filter(|l| l.nexus == from && l.file_id == Some(wanted.file_id))
        .and_then(|l| l.grant);
    if state.mod_imports.running(mod_id) {
        return Err(AppError::BadRequest("this mod is being downloaded already".into()));
    }
    let (file, response) = nexus.download(&from, wanted.file_id, grant.as_ref()).await?;
    let name = archive_name(&file.file_name)?;
    let total = response.content_length().unwrap_or(file.size_bytes.max(0) as u64);
    if total > state.config.mod_max_bytes {
        return Err(too_large(state.config.mod_max_bytes));
    }
    let dir = mods_dir(&state);
    tokio::fs::create_dir_all(&dir).await.map_err(anyhow::Error::from)?;
    if !state.mod_imports.begin(id, mod_id, total) {
        return Err(AppError::BadRequest("this mod is being downloaded already".into()));
    }
    tokio::spawn(async move {
        let tmp = dir.join(format!("{mod_id}.nexus"));
        // Without the address, which is signed for this account.
        let stream = response.bytes_stream().map_err(reqwest::Error::without_url);
        let result =
            store_archive(&state, (id, mod_id), name, stream, &tmp, |done| state.mod_imports.progress(mod_id, done))
                .await;
        let error = match result {
            // Deleted while it was downloading.
            Ok(_) | Err(AppError::NotFound) => None,
            Err(e) => {
                tracing::warn!(mod_id, error = ?e, "downloading a mod from Nexus Mods failed");
                Some(match e {
                    AppError::Internal(_) => "storing the archive failed; see the server's log".into(),
                    e => e.to_string(),
                })
            }
        };
        state.mod_imports.finish(mod_id, error);
    });
    Ok(StatusCode::ACCEPTED)
}

/// `GET /admin/games/{id}/mod-imports`: downloads from Nexus Mods that are
/// running or failed.
pub async fn imports(State(state): State<AppState>, _admin: AdminUser, Path(id): Path<i64>) -> Json<Vec<Import>> {
    Json(state.mod_imports.of_game(id))
}

pub async fn delete(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, mod_id)): Path<(i64, i64)>,
) -> AppResult<StatusCode> {
    let m = load(&state, id, mod_id).await?;
    sqlx::query("DELETE FROM mods WHERE id = ?").bind(mod_id).execute(&state.db).await?;
    state.mod_imports.clear_error(mod_id);
    if let Some(path) = archive_path(&state, &m) {
        let _ = tokio::fs::remove_file(path).await;
    }
    Ok(StatusCode::NO_CONTENT)
}
