//! Authentication for the Codex process managed by SeeAgents. Each additional login
//! belongs to Codex itself. Its rollout directories are shared so switching the
//! login does not fork a thread or copy its conversation.
pub mod quota;
use crate::models::{AccountRecord, ProviderKind};
use crate::store::{create_private_dir, read_optional, write_private};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use uuid::Uuid;

pub(crate) static NATIVE_LAUNCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static ROOT: OnceLock<PathBuf> = OnceLock::new();
pub fn init(data: &Path, store: std::sync::Arc<crate::store::Store>, client: reqwest::Client) {
    quota::init(store, client);
    let _ = ROOT.set(data.join("gpt-accounts"));
}
fn root() -> Result<&'static Path, String> {
    ROOT.get()
        .map(PathBuf::as_path)
        .ok_or_else(|| "GPT accounts are not initialized".into())
}
pub(crate) fn primary() -> Result<PathBuf, String> {
    std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|d| d.join(".codex")))
        .ok_or_else(|| "Missing Codex home".into())
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Login {
    workspace: String,
    email: String,
}
pub(crate) fn read_auth(dir: &Path) -> Option<Value> {
    // Skip unknown fields (including the native refresh token) while streaming.
    #[derive(Deserialize, Serialize)]
    struct Tokens {
        account_id: Option<String>,
        id_token: Option<String>,
        access_token: Option<String>,
    }
    #[derive(Deserialize, Serialize)]
    struct Auth {
        auth_mode: Option<String>,
        tokens: Tokens,
    }
    let file = fs::File::open(dir.join("auth.json")).ok()?;
    let auth: Auth = serde_json::from_reader(std::io::BufReader::new(file)).ok()?;
    serde_json::to_value(auth).ok()
}
fn login(dir: &Path) -> Option<Login> {
    let auth = read_auth(dir)?;
    let tokens = auth.get("tokens")?;
    tokens
        .get("access_token")?
        .as_str()
        .filter(|s| !s.is_empty())?;
    let claims = crate::providers::codex::decode_jwt_claims(tokens.get("id_token")?.as_str()?)?;
    Some(Login {
        workspace: tokens.get("account_id")?.as_str()?.to_owned(),
        email: claims.get("email")?.as_str()?.to_owned(),
    })
}
#[derive(Serialize, Deserialize)]
struct Selection {
    id: Uuid,
    login: Login,
}
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Saved {
    Profile(Selection),
    Quota(quota::Target),
}
fn selection() -> Result<Option<Saved>, String> {
    let Some(root) = ROOT.get() else {
        return Ok(None);
    };
    selection_in(root)
}
/// The account in the list that Codex sessions started here run on.
pub fn selected_account() -> Result<Option<String>, String> {
    Ok(match selection()? {
        Some(Saved::Quota(target)) => Some(target.account_id),
        _ => None,
    })
}
fn cli_root() -> PathBuf {
    ROOT.get()
        .cloned()
        .unwrap_or_else(|| crate::store::default_data_dir().join("gpt-accounts"))
}

/// Resolve the login that configure_cli will use, including standalone CLI selections.
pub(crate) fn delegation_account_id(accounts: &[AccountRecord]) -> Option<String> {
    delegation_account_id_in(&cli_root(), accounts)
}

/// `selected_account`, also in a standalone CLI, which has not initialized this module.
pub(crate) fn chosen_account() -> Option<String> {
    chosen_account_in(&cli_root())
}

fn chosen_account_in(root: &Path) -> Option<String> {
    match selection_in(root).ok()?? {
        Saved::Quota(target) => Some(target.account_id),
        Saved::Profile(_) => None,
    }
}

fn delegation_account_id_in(root: &Path, accounts: &[AccountRecord]) -> Option<String> {
    let saved = selection_in(root).ok()?;
    let dir = match &saved {
        Some(Saved::Quota(q)) => {
            return accounts.iter().find(|a| q.matches(a)).map(|a| a.id.clone());
        }
        Some(Saved::Profile(p)) => root.join(p.id.to_string()),
        None => primary().ok()?,
    };
    let auth = read_auth(&dir)?;
    if auth["auth_mode"]
        .as_str()
        .is_some_and(|mode| mode != "chatgpt")
    {
        return None;
    }
    let login = crate::providers::codex::local_account(&auth)?;
    if let Some(Saved::Profile(p)) = saved
        && (login.email.as_ref() != Some(&p.login.email)
            || auth["tokens"]["account_id"] != p.login.workspace)
    {
        return None;
    }
    accounts
        .iter()
        .filter(|a| {
            a.provider == ProviderKind::Codex
                && a.enabled
                && crate::models::listed_login(a, accounts)
        })
        .filter(|a| crate::providers::codex::matching_local_login(a, &login))
        .max_by_key(|a| a.last_synced_at)
        .map(|a| a.id.clone())
}

fn selection_in(root: &Path) -> Result<Option<Saved>, String> {
    read_optional(&root.join("selected.json"))
        .map_err(|e| e.to_string())?
        .map(|b| serde_json::from_slice::<Option<Saved>>(&b).map_err(|e| e.to_string()))
        .transpose()
        .map(Option::flatten)
}
pub fn customized() -> Result<bool, String> {
    Ok(selection()?.is_some())
}

#[derive(Serialize)]
pub struct Entry {
    id: Uuid,
    email: String,
    workspace: String,
}
#[derive(Serialize)]
pub struct Accounts {
    selected: Option<Uuid>,
    default_email: Option<String>,
    accounts: Vec<Entry>,
}
pub fn list() -> Result<Accounts, String> {
    let root = root()?;
    let mut accounts = Vec::new();
    if root.exists() {
        for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if !entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                continue;
            }
            if let Ok(id) = Uuid::parse_str(&entry.file_name().to_string_lossy())
                && let Some(l) = login(&entry.path())
            {
                accounts.push(Entry {
                    id,
                    email: l.email,
                    workspace: l.workspace,
                });
            }
        }
    }
    accounts.sort_by(|a, b| (&a.email, a.id).cmp(&(&b.email, b.id)));
    Ok(Accounts {
        selected: selection()?.and_then(|s| match s {
            Saved::Profile(p) => Some(p.id),
            Saved::Quota(_) => None,
        }),
        default_email: login(&primary()?).map(|l| l.email),
        accounts,
    })
}
pub fn prepare() -> Result<String, String> {
    let dir = root()?.join(Uuid::new_v4().to_string());
    create_private_dir(&dir).map_err(|e| e.to_string())?;
    share_history(&primary()?, &dir)?;
    let path = dir.to_string_lossy();
    Ok(if cfg!(windows) {
        format!(
            "$env:CODEX_HOME='{}'; codex -c 'cli_auth_credentials_store=\"file\"' login --device-auth",
            path.replace('\'', "''")
        )
    } else {
        format!(
            "CODEX_HOME='{}' codex -c 'cli_auth_credentials_store=\"file\"' login --device-auth",
            path.replace('\'', r"'\''")
        )
    })
}

/// Whether `dest` already resolves to `source` (a symlink, or a Windows junction).
fn already_linked(source: &Path, dest: &Path) -> bool {
    fs::read_link(dest).is_ok_and(|p| p == source)
        || fs::canonicalize(dest)
            .ok()
            .zip(fs::canonicalize(source).ok())
            .is_some_and(|(d, s)| d == s && fs::symlink_metadata(dest).is_ok_and(|m| !m.is_file()))
}

pub(crate) fn link(source: &Path, dest: &Path, directory: bool) -> Result<(), String> {
    if already_linked(source, dest) {
        return Ok(());
    }
    #[cfg(unix)]
    let result = {
        let _ = directory;
        std::os::unix::fs::symlink(source, dest)
    };
    #[cfg(windows)]
    let result = if directory {
        std::os::windows::fs::symlink_dir(source, dest)
    } else {
        std::os::windows::fs::symlink_file(source, dest)
    };
    if result.is_err() && already_linked(source, dest) {
        return Ok(());
    }
    // Windows only allows symlinks with Developer Mode or as an administrator.
    #[cfg(windows)]
    if result.is_err() {
        return windows_fallback(source, dest, directory);
    }
    result.map_err(|e| {
        format!(
            "Could not share {} with this GPT login: {e}",
            source.display()
        )
    })
}

/// Without symlink rights: a junction for a folder (no rights needed), a hard link
/// or a copy for a file. A missing optional file is left out instead of failing.
#[cfg(windows)]
fn windows_fallback(source: &Path, dest: &Path, directory: bool) -> Result<(), String> {
    let fail = |e: String| {
        format!(
            "Could not share {} with this GPT login: {e}",
            source.display()
        )
    };
    if !source.exists() {
        return Ok(());
    }
    if directory {
        return match junction::create(source, dest) {
            Ok(()) => Ok(()),
            Err(_) if already_linked(source, dest) => Ok(()),
            Err(e) => Err(fail(e.to_string())),
        };
    }
    if same_file::is_same_file(source, dest).unwrap_or(false) {
        return Ok(());
    }
    // Never copy onto an existing hard link: another launch may already have
    // installed it, and overwriting it would also truncate the source.
    let staged = dest.with_file_name(format!(".seeagents-link-{}", Uuid::new_v4()));
    let install = fs::hard_link(source, &staged)
        .or_else(|e| {
            if dest
                .file_name()
                .is_some_and(|name| name == ".git-credentials")
            {
                return Err(e);
            }
            fs::copy(source, &staged).map(|_| ())
        })
        .and_then(|()| fs::rename(&staged, dest));
    let _ = fs::remove_file(staged);
    match install {
        Ok(()) => Ok(()),
        Err(_) if same_file::is_same_file(source, dest).unwrap_or(false) => Ok(()),
        Err(e) => Err(fail(e.to_string())),
    }
}
fn share_history(home: &Path, dir: &Path) -> Result<(), String> {
    for name in ["sessions", "archived_sessions"] {
        let source = home.join(name);
        if !source.is_dir() {
            create_private_dir(&source).map_err(|e| e.to_string())?;
        }
        link(&source, &dir.join(name), true)?;
    }
    // Inherit user policy, model choices, tools and instructions from the normal CLI.
    for (name, directory) in [
        ("config.toml", false),
        ("AGENTS.md", false),
        ("AGENTS.override.md", false),
        ("rules", true),
        ("skills", true),
        ("managed_config.toml", false),
    ] {
        link(&home.join(name), &dir.join(name), directory)?;
    }
    for (name, directory) in [
        ("plugins", true),
        ("hooks.json", false),
        ("hooks", true),
        ("prompts", true),
    ] {
        let source = home.join(name);
        let dest = dir.join(name);
        if source.exists() && !dest.exists() {
            link(&source, &dest, directory)?;
        }
    }
    Ok(())
}
pub fn select(id: Option<Uuid>) -> Result<(), String> {
    let record = if let Some(id) = id {
        let dir = root()?.join(id.to_string());
        let login = login(&dir).ok_or("Finish signing in to this GPT account first")?;
        share_history(&primary()?, &dir)?;
        Some(Selection { id, login })
    } else {
        None
    };
    save(record.map(Saved::Profile))
}
fn save(record: Option<Saved>) -> Result<(), String> {
    write_private(
        &root()?.join("selected.json"),
        &serde_json::to_vec(&record).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
pub fn configure(cmd: &mut tokio::process::Command) -> Result<Option<quota::Target>, String> {
    let Some(saved) = selection()? else {
        return Ok(None);
    };
    let quota = match &saved {
        Saved::Quota(q) => Some(q.clone()),
        _ => None,
    };
    configure_saved(cmd, root()?, &saved, quota.is_some())?;
    Ok(quota)
}

/// Native terminals and the standalone delegate command do not have an app-server
/// login handshake. Use the selected profile's short-lived access token on disk.
pub(crate) fn configure_cli(
    cmd: &mut tokio::process::Command,
    accounts: &[crate::models::AccountRecord],
) -> Result<(), String> {
    let root = cli_root();
    let Some(saved) = selection_in(&root)? else {
        return Ok(());
    };
    if let Saved::Quota(q) = &saved {
        let account = accounts
            .iter()
            .find(|a| q.matches(a))
            .ok_or("quota_account_unavailable")?;
        q.write_cli_login(&root, account)?;
    }
    configure_saved(cmd, &root, &saved, false)
}

pub(crate) async fn native_options() -> Result<tokio::process::Command, String> {
    let mut options = tokio::process::Command::new("codex");
    configure_native(&mut options).await?;
    Ok(options)
}

pub(crate) async fn configure_native(options: &mut tokio::process::Command) -> Result<(), String> {
    if let Some(saved) = selection()? {
        if let Saved::Quota(q) = &saved {
            q.tokens(None, false).await?;
        }
        configure_saved(options, root()?, &saved, false)?;
    }
    Ok(())
}

fn configure_saved(
    cmd: &mut tokio::process::Command,
    root: &Path,
    saved: &Saved,
    ephemeral: bool,
) -> Result<(), String> {
    let home = std::env::var_os("SEEAGENTS_PRIMARY_CODEX_HOME")
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(primary)?;
    cmd.env("SEEAGENTS_PRIMARY_CODEX_HOME", &home);
    let dir = match saved {
        Saved::Quota(q) => {
            let dir = q.profile_dir(root);
            create_private_dir(&dir).map_err(|e| e.to_string())?;
            if home != dir {
                share_history(&home, &dir)?;
            }
            dir
        }
        Saved::Profile(s) => {
            let dir = root.join(s.id.to_string());
            if login(&dir).as_ref() != Some(&s.login) {
                return Err("The selected GPT login changed. Choose the account again.".into());
            }
            dir
        }
    };
    configure_auth(cmd, &dir, ephemeral);
    configure_sqlite(cmd, &home)
}

pub(crate) fn configure_auth(cmd: &mut tokio::process::Command, dir: &Path, ephemeral: bool) {
    cmd.env("CODEX_HOME", dir)
        .env_remove("CODEX_API_KEY")
        .env_remove("CODEX_ACCESS_TOKEN")
        .env_remove("OPENAI_API_KEY")
        .arg("-c")
        .arg(if ephemeral {
            "cli_auth_credentials_store=\"ephemeral\""
        } else {
            "cli_auth_credentials_store=\"file\""
        });
}

fn configure_sqlite(cmd: &mut tokio::process::Command, home: &Path) -> Result<(), String> {
    // Preserve the default thread index as well as the actual rollout files.
    let config = fs::read_to_string(home.join("config.toml"))
        .ok()
        .and_then(|s| toml::from_str::<toml::Table>(&s).ok());
    if config.as_ref().and_then(|c| c.get("sqlite_home")).is_none()
        && std::env::var_os("CODEX_SQLITE_HOME").is_none()
    {
        cmd.env("CODEX_SQLITE_HOME", home);
        cmd.arg("-c").arg(format!(
            "sqlite_home={}",
            serde_json::to_string(&home).map_err(|e| e.to_string())?
        ));
    }
    Ok(())
}

#[cfg(test)]
mod link_tests {
    use super::link;
    use std::fs;

    #[cfg(windows)]
    #[test]
    fn shares_without_symlink_rights_and_survives_a_replaced_source_file() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let source = root.join("original folder");
        let dest = root.join("linked folder");
        fs::create_dir_all(&source).unwrap();
        super::windows_fallback(&source, &dest, true).unwrap();
        super::windows_fallback(&source, &dest, true).unwrap();
        let cfg = source.join("config.toml");
        let linked = root.join("linked.toml");
        fs::write(&cfg, "first").unwrap();
        super::windows_fallback(&cfg, &linked, false).unwrap();
        super::windows_fallback(&cfg, &linked, false).unwrap();
        fs::remove_file(&cfg).unwrap();
        fs::write(&cfg, "second").unwrap();
        super::windows_fallback(&cfg, &linked, false).unwrap();
        assert_eq!(fs::read_to_string(&linked).unwrap(), "second");
        assert_eq!(
            fs::read_to_string(dest.join("config.toml")).unwrap(),
            "second"
        );
        junction::delete(&dest).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shares_folders_and_files_and_is_idempotent() {
        let root = std::env::temp_dir().join(format!("seeagents-link-{}", uuid::Uuid::new_v4()));
        let (home, profile) = (root.join("home"), root.join("profile"));
        fs::create_dir_all(home.join("sessions")).unwrap();
        fs::create_dir_all(&profile).unwrap();
        fs::write(home.join("config.toml"), "model = \"x\"").unwrap();

        for _ in 0..2 {
            link(&home.join("sessions"), &profile.join("sessions"), true).unwrap();
            link(
                &home.join("config.toml"),
                &profile.join("config.toml"),
                false,
            )
            .unwrap();
        }
        // A file written through the shared folder is the same file at home.
        fs::write(profile.join("sessions").join("a.jsonl"), "{}").unwrap();
        assert!(home.join("sessions").join("a.jsonl").is_file());
        assert_eq!(
            fs::read_to_string(profile.join("config.toml")).unwrap(),
            "model = \"x\""
        );
        // A missing optional file is not an error.
        link(&home.join("AGENTS.md"), &profile.join("AGENTS.md"), false).unwrap();

        // Remove the link itself, never the shared folder's contents.
        let _ = fs::remove_dir(profile.join("sessions"));
        let _ = fs::remove_file(profile.join("sessions"));
        assert!(home.join("sessions").join("a.jsonl").is_file());
        fs::remove_dir_all(&root).unwrap();
    }
}

/// Tracking is about the quota: the account chosen to run on works without it.
#[cfg(all(test, unix))]
#[tokio::test]
async fn the_chosen_account_runs_while_it_is_not_tracked() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;
    if crate::keep_awake::run_isolated() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Arc::new(crate::store::Store::load_from(dir.path()));
    init(dir.path(), store.clone(), reqwest::Client::new());
    let claims = json!({"https://api.openai.com/auth": {"chatgpt_account_id": "team"},
        "exp": chrono::Utc::now().timestamp() + 3600});
    let token = format!("a.{}.b", URL_SAFE_NO_PAD.encode(claims.to_string()));
    let account: AccountRecord = serde_json::from_value(json!({
        "id": "codex-untracked", "label": "x", "provider": "codex", "source": "o_auth",
        "enabled": false,
        "credentials": {"access_token": token, "external_account_id": "team"},
    }))
    .unwrap();
    store.upsert_account(account).await.unwrap();
    let saved = json!({"account_id": "codex-untracked", "workspace": "team"});
    save(Some(serde_json::from_value(saved).unwrap())).unwrap();
    let Some(Saved::Quota(target)) = selection().unwrap() else {
        panic!("the chosen account is not read");
    };
    let login = target.tokens(None, false).await;
    assert_eq!(
        login.map(|l| l.params["accessToken"].clone()),
        Ok(json!(token))
    );
    // The delegate command and terminals, and what Account limits shows.
    let accounts = store.snapshot().await.accounts;
    assert_eq!(
        delegation_account_id(&accounts).as_deref(),
        Some("codex-untracked")
    );
    let status = json!(quota::status(&accounts).unwrap());
    assert_eq!(status["eligible"], json!(["codex-untracked"]));
}

#[test]
fn delegation_follows_the_selected_workspace_member() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let selected = root.join("selected.json");
    let auth = |email: &str| {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let payload = URL_SAFE_NO_PAD.encode(json!({"email":email}).to_string());
        json!({"tokens":{"access_token":"fixture","account_id":"team","id_token":format!("a.{payload}.b")}})
    };
    let alice = auth("alice@example.org");
    let mut a = crate::providers::codex::local_account(&alice).unwrap();
    let mut b = crate::providers::codex::local_account(&auth("bob@example.org")).unwrap();
    a.id = "codex-oauth-team".into();
    b.id = "codex-oauth-team-extra".into();
    b.last_synced_at = Some(chrono::Utc::now());
    let accounts = [a, b];
    let id = Uuid::new_v4();
    let profile = root.join(id.to_string());
    fs::create_dir(&profile).unwrap();
    fs::write(profile.join("auth.json"), alice.to_string()).unwrap();
    let pick = |value: Value| {
        fs::write(&selected, value.to_string()).unwrap();
        delegation_account_id_in(root, &accounts).unwrap()
    };
    assert_eq!(
        pick(json!({"id":id,"login":login(&profile)})),
        accounts[0].id
    );
    // Codex's own login in that profile, not the one saved for the account.
    assert_eq!(chosen_account_in(root), None);
    for a in &accounts {
        assert_eq!(pick(json!({"account_id":a.id,"workspace":"team"})), a.id);
        assert_eq!(chosen_account_in(root).as_ref(), Some(&a.id));
    }
}
