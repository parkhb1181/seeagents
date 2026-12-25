//! Separate CLI homes: users sign in directly with the provider's own CLI.
//! Account/profile metadata and session bindings are kept in the private data dir;
//! no credentials, settings or history are copied from the user's default home.
use crate::models::{AccountRecord, ProviderKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const CLAUDE_ENV: &str = "CLAUDE_CONFIG_DIR";
pub const VAULT_DISABLED: &str = "credential_vault_disabled";
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());

pub fn init(data_dir: &Path) {
    let _ = DATA_DIR.set(data_dir.to_path_buf());
}
#[cfg(test)]
fn root() -> PathBuf {
    std::env::temp_dir().join(format!("seeagents-test-profiles-{}", std::process::id()))
}
#[cfg(not(test))]
fn root() -> PathBuf {
    DATA_DIR
        .get()
        .cloned()
        .unwrap_or_else(crate::store::default_data_dir)
        .join("profiles")
}
pub fn supported(provider: ProviderKind) -> bool {
    provider == ProviderKind::Claude
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    profiles: BTreeMap<String, String>, // account id -> expected login email
    sessions: BTreeMap<String, Bound>,  // session id -> original login
    handoffs: BTreeMap<String, Continuation>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Bound {
    account: Option<String>,
    email: Option<String>,
    /// The account chosen in Account limits at the last launch, whose saved login the
    /// session then ran on. Only a note of that: it chooses no login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Continuation {
    pub next: String,
    pub account: String,
    pub source_email: Option<String>,
    #[serde(default)]
    pub source_marker: Option<String>,
    pub cwd: String,
}
pub fn continuations() -> Result<BTreeMap<String, Continuation>, String> {
    index(|i| Ok((i.handoffs.clone(), false)))
}
pub fn record_continuation(source: &str, continuation: Continuation) -> Result<(), String> {
    index(|i| {
        i.handoffs.insert(source.to_owned(), continuation);
        Ok(((), true))
    })
}
fn load(dir: &Path) -> Result<Index, String> {
    match crate::store::read_optional(&dir.join("index.json")).map_err(|e| e.to_string())? {
        Some(raw) => serde_json::from_slice(&raw).map_err(|e| e.to_string()),
        None => Ok(Index::default()),
    }
}
fn index<R>(f: impl FnOnce(&mut Index) -> Result<(R, bool), String>) -> Result<R, String> {
    let _guard = LOCK.lock().map_err(|e| e.to_string())?;
    let dir = root();
    let mut i = load(&dir)?;
    let (out, changed) = f(&mut i)?;
    if changed {
        let bytes = serde_json::to_vec(&i).map_err(|e| e.to_string())?;
        crate::store::write_private(&dir.join("index.json"), &bytes).map_err(|e| e.to_string())?;
    }
    Ok(out)
}
pub fn folder_name(id: &str) -> String {
    // Provider account ids normally are already safe path components.
    if !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !cfg!(windows)
    {
        return id.to_owned();
    }
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    let hash = format!("{:x}", Sha256::digest(id.as_bytes()));
    format!("{safe}-{}", &hash[..16])
}
fn profile_dir(id: &str) -> PathBuf {
    root().join(folder_name(id))
}
/// Scan isolated transcripts as well as the default CLI's transcripts.
pub fn homes() -> Vec<PathBuf> {
    known_homes().unwrap_or_default()
}
/// `Err`: which there are could not be read.
pub fn known_homes() -> Result<Vec<PathBuf>, String> {
    index(|i| Ok((i.profiles.keys().map(|id| profile_dir(id)).collect(), false)))
}
pub fn project_roots() -> Vec<PathBuf> {
    homes()
        .into_iter()
        .map(|dir| dir.join("projects"))
        .collect()
}
fn claude_login_email(dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join(".claude.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.pointer("/oauthAccount/emailAddress")?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}
fn default_claude_email() -> Option<String> {
    if let Some(dir) = std::env::var_os(CLAUDE_ENV).filter(|s| !s.is_empty()) {
        return claude_login_email(Path::new(&dir));
    }
    let home = dirs::home_dir()?;
    claude_login_email(&home).or_else(|| claude_login_email(&home.join(".claude")))
}
fn has_claude_login(dir: &Path) -> Result<bool, &'static str> {
    let has_file = dir.join(".credentials.json").is_file();
    if cfg!(target_os = "macos") && !has_file && !crate::settings::current().credential_vault {
        return Err(VAULT_DISABLED);
    }
    #[cfg(all(target_os = "macos", not(test)))]
    if !has_file {
        let hash = format!("{:x}", Sha256::digest(dir.as_os_str().as_encoded_bytes()));
        return Ok(std::process::Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                &format!("Claude Code-credentials-{}", &hash[..8]),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success()));
    }
    Ok(has_file)
}
/// The command for a terminal that runs Claude Code in the CLI home `dir`: the one named
/// in Settings, else the `claude` that terminal finds.
pub(crate) fn command(dir: &Path, args: &str) -> String {
    let quoted = |path: &Path| {
        let inside = if cfg!(windows) { "''" } else { r"'\''" };
        format!("'{}'", path.display().to_string().replace('\'', inside))
    };
    let dir = quoted(dir);
    let named = crate::settings::current().cli_override("claude");
    let named = named.as_deref().map(quoted);
    if cfg!(windows) {
        let claude = named.map_or_else(|| "claude".into(), |path| format!("& {path}"));
        format!("$env:{CLAUDE_ENV}={dir}; {claude} {args}")
    } else {
        let claude = named.as_deref().unwrap_or("claude");
        format!("{CLAUDE_ENV}={dir} {claude} {args}")
    }
}
/// A sign-in folder made by "Add a Claude account": the user signs in with Claude
/// Code's own `claude auth login` into it, and SeeAgents only reads the result.
const LOGIN_PREFIX: &str = "login-";

/// Make an empty CLI home for a new sign-in and remember it, so discovery and the
/// transcript scan include it. Returns its id and folder.
pub fn start_login() -> Result<(String, PathBuf), String> {
    let id = format!("{LOGIN_PREFIX}{}", uuid::Uuid::new_v4().simple());
    let dir = profile_dir(&id);
    index(|i| {
        crate::store::create_private_dir(&dir).map_err(|e| e.to_string())?;
        i.profiles.insert(id.clone(), String::new());
        Ok(((), true))
    })?;
    Ok((id, dir))
}

/// The folder of a sign-in started by [`start_login`].
pub fn login_dir(id: &str) -> Option<PathBuf> {
    if !id.starts_with(LOGIN_PREFIX) {
        return None;
    }
    index(|i| Ok((i.profiles.contains_key(id).then(|| profile_dir(id)), false)))
        .ok()
        .flatten()
}

/// Forget a sign-in folder that never got a login (cancelled or abandoned).
pub fn drop_login(id: &str) {
    let Some(dir) = login_dir(id) else { return };
    // Signed in now or before (then signed out): it may hold conversations.
    if claude_login_email(&dir).is_some()
        // Without Keychain access only a completely empty home is safe to discard.
        || has_claude_login(&dir).unwrap_or_else(|_| {
            !std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_none())
        })
        || std::fs::read_dir(dir.join("projects")).is_ok_and(|mut d| d.next().is_some())
    {
        return;
    }
    let _ = index(|i| {
        i.profiles.remove(id);
        Ok(((), true))
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// The email a CLI home is signed in to, when it has a login.
pub fn login_email(dir: &Path) -> Result<Option<String>, &'static str> {
    let Some(email) = claude_login_email(dir) else {
        return Ok(None);
    };
    Ok(has_claude_login(dir)?.then_some(email))
}
#[derive(Debug, Clone, Serialize)]
pub struct ProfileView {
    pub account_id: String,
    pub provider: ProviderKind,
    pub state: &'static str,
    pub dir: Option<String>,
    pub login_command: Option<String>,
    pub logout_command: Option<String>,
    pub login_email: Option<String>,
    /// A session on this profile would run on the account's saved login instead of the
    /// profile's own (`provider_login::saved_login_of`).
    pub uses_saved_login: bool,
}
fn state(dir: &Path, expected: Option<&str>) -> &'static str {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_dir()) {
        return "needs_login";
    }
    match (claude_login_email(dir), expected) {
        (Some(email), Some(expected)) => match has_claude_login(dir) {
            Ok(false) => "needs_login",
            _ if !email.eq_ignore_ascii_case(expected.trim()) => "mismatch",
            Err(code) => code,
            Ok(true) => "ready",
        },
        _ => "needs_login",
    }
}
fn view(account: &AccountRecord, exists: bool) -> ProfileView {
    let mut v = ProfileView {
        account_id: account.id.clone(),
        provider: account.provider,
        state: if supported(account.provider)
            && account
                .email
                .as_deref()
                .is_some_and(|e| !e.trim().is_empty())
        {
            "none"
        } else {
            "unsupported"
        },
        dir: None,
        login_command: None,
        logout_command: None,
        login_email: None,
        uses_saved_login: false,
    };
    if v.state == "unsupported" || !exists {
        return v;
    }
    use crate::provider_login::{Run, saved_login_of};
    v.uses_saved_login =
        saved_login_of(Run::Session, account.provider).as_ref() == Some(&account.id);
    let dir = profile_dir(&account.id);
    v.state = state(&dir, account.email.as_deref());
    v.login_email = claude_login_email(&dir);
    v.dir = Some(dir.display().to_string());
    v.login_command = Some(command(&dir, "auth login"));
    v.logout_command = Some(command(&dir, "auth logout"));
    v
}
pub fn views(
    accounts: &[AccountRecord],
    registered: &BTreeMap<String, String>,
) -> Vec<ProfileView> {
    let ids = index(|i| Ok((i.profiles.clone(), false))).unwrap_or_default();
    accounts
        .iter()
        .map(|a| {
            let linked = registered
                .get(&a.id)
                .is_some_and(|folder| *folder == folder_name(&a.id));
            let mut v = view(a, linked && ids.contains_key(&a.id));
            if matches!(v.state, "ready" | VAULT_DISABLED)
                && !ids.get(&a.id).is_some_and(|expected| {
                    v.login_email
                        .as_deref()
                        .is_some_and(|email| email.eq_ignore_ascii_case(expected.trim()))
                })
            {
                v.state = "mismatch";
            }
            v
        })
        .collect()
}
pub fn create(account: &AccountRecord) -> Result<ProfileView, String> {
    if !supported(account.provider) {
        return Err("Unsupported provider".into());
    }
    let email = account
        .email
        .as_deref()
        .filter(|e| !e.trim().is_empty())
        .ok_or("An account email is required to verify the profile login")?;
    let dir = profile_dir(&account.id);
    index(|i| {
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| !m.file_type().is_dir()) {
            return Err("Account profile path is not a directory".into());
        }
        crate::store::create_private_dir(&dir).map_err(|e| e.to_string())?;
        i.profiles.insert(account.id.clone(), email.to_owned());
        Ok(((), true))
    })?;
    Ok(view(account, true))
}
/// The profile of an account asked for by name, tracked or not. Nothing is picked here:
/// automatic choices go by the recommendations, which hold tracked accounts only.
pub fn ready_dir(
    account: &AccountRecord,
    registered: &BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    if !supported(account.provider) {
        return Err("Account is not available".into());
    }
    let v = views(std::slice::from_ref(account), registered)
        .pop()
        .ok_or("Unknown profile")?;
    if v.state == VAULT_DISABLED {
        return Err(v.state.into());
    }
    if v.state != "ready" {
        return Err("Sign in to this account's profile in Accounts first".into());
    }
    Ok(profile_dir(&account.id))
}
pub fn bind(provider: ProviderKind, session: &str, account: &str) -> Result<(), String> {
    if !supported(provider) {
        return Err("Unsupported provider".into());
    }
    index(|i| {
        let email = i.profiles.get(account).cloned().ok_or("Unknown profile")?;
        i.sessions.insert(
            session.to_owned(),
            Bound {
                account: Some(account.to_owned()),
                email: Some(email),
                saved: None,
            },
        );
        Ok(((), true))
    })
}
pub fn unbind(provider: ProviderKind, session: &str) {
    if supported(provider) {
        let _ = index(|i| Ok(((), i.sessions.remove(session).is_some())));
    }
}
pub fn inherit(provider: ProviderKind, parent: &str, child: &str) -> Result<(), String> {
    if !supported(provider) {
        return Ok(());
    }
    index(|i| {
        let Some(binding) = i.sessions.get(parent).cloned() else {
            return Ok(((), false));
        };
        i.sessions.insert(child.to_owned(), binding);
        Ok(((), true))
    })
}
fn binding(provider: ProviderKind, session: &str) -> Result<Option<Bound>, String> {
    if !supported(provider) {
        return Ok(None);
    }
    index(|i| Ok((i.sessions.get(session).cloned(), false)))
}
pub fn account_of(provider: ProviderKind, session: &str) -> Result<Option<String>, String> {
    Ok(binding(provider, session)?.and_then(|b| b.account))
}

/// The login the next turn of a session runs on, for help after it was refused. Never a
/// token.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "login", rename_all = "lowercase")]
pub enum SessionLogin {
    /// The CLI's own.
    Default,
    /// That of a profile or sign-in folder, with the command that signs in to it.
    Profile { login_command: String },
    /// The account chosen in Account limits, read from a login on this computer that is
    /// not there any more.
    Local,
    /// The account chosen in Account limits, whose login SeeAgents keeps itself. Signing in
    /// to the same account again renews it (`Store::merge_signed_in_account`).
    Saved,
}

/// Where the login of the account chosen in Account limits comes from.
fn chosen_login(account: Option<&AccountRecord>) -> SessionLogin {
    use crate::models::AccountSource;
    let Some(account) = account
        .filter(|a| a.provider == ProviderKind::Claude && a.source == AccountSource::LocalAuto)
    else {
        return SessionLogin::Saved;
    };
    let is_its = |email: Option<String>| {
        let own = account.email.as_deref().map(str::trim);
        email.is_some_and(|email| own.is_some_and(|own| own.eq_ignore_ascii_case(&email)))
    };
    // In the order in which it is read (`claude::reread_local`).
    if is_its(default_claude_email()) {
        return SessionLogin::Default;
    }
    match homes().into_iter().find(|h| is_its(claude_login_email(h))) {
        Some(home) => SessionLogin::Profile {
            login_command: command(&home, "auth login"),
        },
        None => SessionLogin::Local,
    }
}

/// `saved`: the account chosen in Account limits (`provider_login::saved_login_of`),
/// whose login is used instead of a profile's own.
pub fn login_of(
    provider: ProviderKind,
    session: &str,
    saved: Option<&str>,
    accounts: &[AccountRecord],
) -> Result<SessionLogin, String> {
    if let Some(saved) = saved {
        let account = accounts
            .iter()
            .find(|a| a.provider == provider && a.id == saved);
        return Ok(chosen_login(account));
    }
    Ok(match account_of(provider, session)? {
        Some(account) => SessionLogin::Profile {
            login_command: command(&profile_dir(&account), "auth login"),
        },
        None => SessionLogin::Default,
    })
}

/// The account and email the session last ran on, as far as they are known.
pub fn session_login(
    provider: ProviderKind,
    session: &str,
) -> Result<(Option<String>, Option<String>), String> {
    Ok(binding(provider, session)?
        .map(Bound::ran_on)
        .unwrap_or_default())
}

impl Bound {
    fn ran_on(self) -> (Option<String>, Option<String>) {
        // The email is that of the profile or of the CLI's own login.
        if self.saved.is_some() && self.saved != self.account {
            (self.saved, None)
        } else {
            (self.account, self.email)
        }
    }
}

fn note_saved(i: &mut Index, session: &str, saved: Option<String>) -> bool {
    let Some(bound) = i.sessions.get_mut(session) else {
        return false;
    };
    let changed = bound.saved != saved;
    bound.saved = saved;
    changed
}

// Remember the login at managed process launch. A resumed default session that
// has run under different logins is ambiguous and needs manual account selection.
fn observe_default(i: &mut Index, session: &str, email: Option<String>) -> bool {
    use std::collections::btree_map::Entry;
    match i.sessions.entry(session.to_owned()) {
        Entry::Vacant(entry) => {
            entry.insert(Bound {
                account: None,
                email,
                saved: None,
            });
            true
        }
        Entry::Occupied(mut entry) => {
            let bound = entry.get_mut();
            if bound.account.is_none()
                && let Some(original) = &bound.email
                && !email
                    .as_ref()
                    .is_some_and(|e| original.eq_ignore_ascii_case(e))
            {
                bound.email = None;
                return true;
            }
            false
        }
    }
}

pub fn launch_env(
    provider: ProviderKind,
    session: Option<&str>,
) -> Result<Option<(&'static str, PathBuf)>, String> {
    let Some(session) = session else {
        return Ok(None);
    };
    if !supported(provider) {
        return Ok(None);
    }
    // An unreadable choice is reported by the launch itself.
    let saved = crate::provider_login::selection(provider).ok().flatten();
    let bound = index(|i| {
        let bound = i.sessions.get(session).filter(|b| b.account.is_some());
        let bound = bound.cloned();
        let observed = bound.is_none() && observe_default(i, session, default_claude_email());
        let noted = note_saved(i, session, saved);
        Ok((bound, observed || noted))
    })?;
    let Some(Bound {
        account: Some(account),
        email,
        ..
    }) = bound
    else {
        return Ok(None);
    };
    let dir = profile_dir(&account);
    // A bound session can let Claude use its own login when the saved email still matches.
    if !matches!(state(&dir, email.as_deref()), "ready" | VAULT_DISABLED) {
        return Err("Sign in to the original account profile before resuming".into());
    }
    Ok(Some((CLAUDE_ENV, dir)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_default_logins_require_manual_selection() {
        let mut index = Index::default();
        assert!(observe_default(&mut index, "s", Some("a@x.org".into())));
        assert!(!observe_default(&mut index, "s", Some("A@x.org".into())));
        assert_eq!(index.sessions["s"].email.as_deref(), Some("a@x.org"));
        assert!(observe_default(&mut index, "s", Some("b@x.org".into())));
        assert!(index.sessions["s"].email.is_none());
        assert!(!observe_default(&mut index, "s", Some("b@x.org".into())));
    }

    #[test]
    fn a_session_is_known_by_the_saved_login_it_ran_on() {
        let mut index = Index::default();
        observe_default(&mut index, "s", Some("cli@x.org".into()));
        let ran_on = |index: &Index| index.sessions["s"].clone().ran_on();
        assert_eq!(ran_on(&index), (None, Some("cli@x.org".into())));
        assert!(note_saved(&mut index, "s", Some("chosen".into())));
        assert!(!note_saved(&mut index, "s", Some("chosen".into())));
        assert_eq!(ran_on(&index), (Some("chosen".into()), None));
        // On its profile: the email is that account's own.
        index.sessions.get_mut("s").unwrap().account = Some("chosen".into());
        let own = (Some("chosen".into()), Some("cli@x.org".into()));
        assert_eq!(ran_on(&index), own);
        assert!(note_saved(&mut index, "s", None));
        assert_eq!(ran_on(&index), own);
        // Written by an earlier version.
        let old: Bound = serde_json::from_str(r#"{"account":null,"email":"a"}"#).unwrap();
        assert_eq!(old.ran_on(), (None, Some("a".into())));
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_session_is_told_the_login_it_runs_on() {
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        let of = |id: &str, source: &str| -> AccountRecord {
            serde_json::from_value(serde_json::json!({
                "id": id, "email": "a@x.org", "provider": "claude", "source": source,
                "label": "a", "enabled": true, "windows": [],
            }))
            .unwrap()
        };
        let account = of("acc", "o_auth");
        let accounts = [account.clone(), of("local", "local_auto")];
        let card = create(&account).unwrap().login_command.unwrap();
        bind(ProviderKind::Claude, "s", "acc").unwrap();
        let login = |session, saved: Option<&str>| {
            login_of(ProviderKind::Claude, session, saved, &accounts).unwrap()
        };
        let own = SessionLogin::Profile {
            login_command: card,
        };
        assert_eq!(login("s", None), own);
        assert_eq!(login("other", None), SessionLogin::Default);
        // The choice in Account limits comes before the profile's own login.
        assert_eq!(login("s", Some("acc")), SessionLogin::Saved);
        assert_eq!(login("other", Some("acc")), SessionLogin::Saved);
        assert_eq!(login("other", Some("removed")), SessionLogin::Saved);
        // A login of this computer: where it is read from is where to sign in again.
        let sign_in = |dir: &Path, email: &str| {
            std::fs::create_dir_all(dir).unwrap();
            let text = serde_json::json!({"oauthAccount": {"emailAddress": email}});
            std::fs::write(dir.join(".claude.json"), text.to_string()).unwrap();
        };
        assert_eq!(login("s", Some("local")), SessionLogin::Local);
        let (_, dir) = start_login().unwrap();
        sign_in(&dir, "A@x.org");
        let there = SessionLogin::Profile {
            login_command: command(&dir, "auth login"),
        };
        assert_eq!(login("s", Some("local")), there);
        let cli = PathBuf::from(std::env::var_os(CLAUDE_ENV).unwrap());
        sign_in(&cli, "b@x.org");
        assert_eq!(login("s", Some("local")), there);
        sign_in(&cli, "a@x.org");
        assert_eq!(login("s", Some("local")), SessionLogin::Default);
    }

    #[test]
    fn folder_names_are_safe_and_distinct() {
        assert!(!folder_name("../a/b").contains('/'));
        assert_ne!(folder_name("a b"), folder_name("a-b"));
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn disabled_vault_blocks_only_a_login_without_a_credentials_file() {
        if crate::keep_awake::run_isolated() {
            return;
        }
        crate::settings::set_current(crate::Settings {
            credential_vault: false,
            ..Default::default()
        });
        let (empty, _) = start_login().unwrap();
        drop_login(&empty);
        assert_eq!(login_dir(&empty), None);
        let (id, dir) = start_login().unwrap();
        assert_eq!(login_email(&dir), Ok(None));
        std::fs::write(
            dir.join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"a@b.c"}}"#,
        )
        .unwrap();
        assert_eq!(login_email(&dir), Err("credential_vault_disabled"));
        drop_login(&id);
        assert_eq!(login_dir(&id), Some(dir.clone()));
        std::fs::write(dir.join(".credentials.json"), "{}").unwrap();
        assert_eq!(login_email(&dir), Ok(Some("a@b.c".into())));
        assert!(!crate::settings::current().credential_vault);
        std::fs::remove_dir_all(root()).unwrap();
    }

    #[test]
    fn login_requires_matching_email_and_credentials() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(state(&dir, Some("a@b.c")), "needs_login");
        std::fs::write(
            dir.join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"a@b.c"}}"#,
        )
        .unwrap();
        assert_eq!(state(&dir, Some("a@b.c")), "needs_login");
        std::fs::write(dir.join(".credentials.json"), "{}").unwrap();
        assert_eq!(state(&dir, Some("A@B.C")), "ready");
        assert_eq!(state(&dir, Some("x@y.z")), "mismatch");
        assert_eq!(state(&dir, None), "needs_login");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn command_quotes_folder() {
        let c = command(Path::new("/a b/it's"), "auth login");
        if !cfg!(windows) {
            assert_eq!(c, r"CLAUDE_CONFIG_DIR='/a b/it'\''s' claude auth login");
        }
    }
}
