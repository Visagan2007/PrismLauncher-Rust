use crate::ui::localization::tr;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Context, RichText, Ui, vec2};
use serde_json::{Value, json};

use crate::auth::Account;
use crate::build_config::endpoints;
use crate::instances::Instance;
use crate::minecraft::LaunchTarget;
use crate::system::http::{HttpConfig, read_limited_bytes};
use crate::system::msa::fetch_profile_and_skin_with_client;

use super::{Event, dialog_buttons, pressed_enter};

const DEBOUNCE_DURATION: Duration = Duration::from_millis(1000);
const MAX_PROFILE_RESPONSE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum NameAvailability {
    Empty,
    InvalidFormat,
    PendingDebounce,
    Checking,
    Available,
    Duplicate,
    NotAllowed,
    Error(String),
}

#[derive(Clone, Debug)]
pub(super) enum ProfileSetupOutcome {
    KeepOpen,
    Cancelled,
    Created {
        account: Box<Account>,
        resume: Option<Box<(Instance, Option<LaunchTarget>)>>,
    },
}

pub(super) struct ProfileSetupState {
    pub(super) account: Account,
    pub(super) resume: Option<(Instance, Option<LaunchTarget>)>,
    pub(super) name_input: String,
    pub(super) availability: NameAvailability,
    pub(super) submitting: bool,
    focus_input: bool,
    dirty_at: Option<Instant>,
    availability_req_id: u64,
    create_req_id: u64,
    submit_error: Option<String>,
    created_account: Option<Account>,
    #[cfg(test)]
    test_client: Option<reqwest::blocking::Client>,
}

impl ProfileSetupState {
    pub(super) fn new(
        account: Account,
        resume: Option<(Instance, Option<LaunchTarget>)>,
    ) -> Self {
        Self {
            account,
            resume,
            name_input: String::new(),
            availability: NameAvailability::Empty,
            submitting: false,
            focus_input: true,
            dirty_at: None,
            availability_req_id: 0,
            create_req_id: 0,
            submit_error: None,
            created_account: None,
            #[cfg(test)]
            test_client: None,
        }
    }

    pub(super) fn on_name_checked(
        &mut self,
        req_id: u64,
        checked_name: &str,
        result: Result<NameAvailability, String>,
    ) {
        if req_id != self.availability_req_id || self.name_input.trim() != checked_name {
            return;
        }
        self.availability = match result {
            Ok(avail) => avail,
            Err(err) => NameAvailability::Error(err),
        };
    }

    pub(super) fn on_profile_created(
        &mut self,
        req_id: u64,
        result: Result<Account, String>,
    ) -> Option<Account> {
        if !self.submitting || req_id != self.create_req_id {
            return None;
        }
        self.submitting = false;
        match result {
            Ok(account) => {
                self.submit_error = None;
                self.account = account.clone();
                self.created_account = Some(account.clone());
                Some(account)
            }
            Err(err) => {
                self.submit_error = Some(err);
                None
            }
        }
    }

    #[cfg(test)]
    pub(super) fn force_check_due_for_test(&mut self) {
        if let Some(past) = Instant::now().checked_sub(DEBOUNCE_DURATION + Duration::from_millis(10))
        {
            self.dirty_at = Some(past);
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        ui: &mut Ui,
        root: &Path,
        http: &HttpConfig,
        tx: &mpsc::Sender<Event>,
        next_id: &mut u64,
    ) -> ProfileSetupOutcome {
        if let Some(account) = self.created_account.take() {
            return ProfileSetupOutcome::Created {
                account: Box::new(account),
                resume: self.resume.take().map(Box::new),
            };
        }

        ui.label(RichText::new(tr("Minecraft Profile Setup")).strong());
        ui.add_space(4.0);
        ui.label(tr("You don't have a Minecraft profile set up yet. Pick your in-game player name:"));
        ui.add_space(6.0);

        let input_resp = ui.add_enabled(
            !self.submitting,
            egui::TextEdit::singleline(&mut self.name_input)
                .hint_text(tr("3-16 characters (A-Z, 0-9, _)"))
                .desired_width(ui.available_width()),
        );
        if self.focus_input && !ui.is_sizing_pass() {
            input_resp.request_focus();
            self.focus_input = false;
        }
        if input_resp.changed() {
            self.submit_error = None;
            let trimmed = self.name_input.trim();
            self.availability_req_id = self.availability_req_id.wrapping_add(1);
            if trimmed.is_empty() {
                self.dirty_at = None;
                self.availability = NameAvailability::Empty;
            } else if !is_valid_profile_name(trimmed) {
                self.dirty_at = None;
                self.availability = NameAvailability::InvalidFormat;
            } else {
                self.dirty_at = Some(Instant::now());
                self.availability = NameAvailability::PendingDebounce;
            }
        }

        if let Some(dirty_at) = self.dirty_at {
            let elapsed = dirty_at.elapsed();
            if elapsed >= DEBOUNCE_DURATION {
                self.dirty_at = None;
                let trimmed = self.name_input.trim().to_owned();
                if is_valid_profile_name(&trimmed) {
                    *next_id = next_id.wrapping_add(1);
                    let req_id = *next_id;
                    self.availability_req_id = req_id;
                    self.availability = NameAvailability::Checking;
                    spawn_name_check(
                        req_id,
                        trimmed,
                        self.mc_token(),
                        http.clone(),
                        #[cfg(test)]
                        self.test_client.clone(),
                        tx.clone(),
                        ctx.clone(),
                    );
                }
            } else {
                ctx.request_repaint_after(DEBOUNCE_DURATION.saturating_sub(elapsed));
            }
        }

        ui.add_space(4.0);
        match &self.availability {
            NameAvailability::Empty => {
                ui.label(
                    RichText::new(
                        tr("Allowed characters: English letters, numbers, and underscores (3-16 chars)."),
                    )
                    .color(ui.visuals().weak_text_color()),
                );
            }
            NameAvailability::InvalidFormat => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "Name must be 3-16 characters of English letters, numbers, or underscores.",
                );
            }
            NameAvailability::PendingDebounce | NameAvailability::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Checking name availability..."));
                });
            }
            NameAvailability::Available => {
                ui.colored_label(Color32::from_rgb(56, 168, 86), "Name is available.");
            }
            NameAvailability::Duplicate => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "This player name is already taken.",
                );
            }
            NameAvailability::NotAllowed => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "This player name is not allowed.",
                );
            }
            NameAvailability::Error(err) => {
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
        }

        if self.submitting {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr("Creating Minecraft profile..."));
            });
        } else if let Some(err) = &self.submit_error {
            ui.add_space(4.0);
            ui.colored_label(ui.visuals().error_fg_color, err);
        }

        ui.add_space(8.0);
        let can_ok = !self.submitting
            && self.dirty_at.is_none()
            && self.availability == NameAvailability::Available
            && is_valid_profile_name(self.name_input.trim());
        let (ok_clicked, cancel_clicked) = dialog_buttons(ui, |ui| {
            let cancel = ui
                .add_enabled(!self.submitting, egui::Button::new(tr("Cancel")).min_size(vec2(78.0, 24.0)))
                .clicked();
            let ok = ui
                .add_enabled(can_ok, egui::Button::new(tr("OK")).min_size(vec2(78.0, 24.0)))
                .clicked();
            (ok, cancel)
        });

        if cancel_clicked && !self.submitting {
            return ProfileSetupOutcome::Cancelled;
        }
        if can_ok && (ok_clicked || pressed_enter(ui, &input_resp)) && !ui.is_sizing_pass() {
            *next_id = next_id.wrapping_add(1);
            let req_id = *next_id;
            self.submitting = true;
            self.create_req_id = req_id;
            self.submit_error = None;
            spawn_create_profile(
                req_id,
                self.name_input.trim().to_owned(),
                self.account.clone(),
                root.to_path_buf(),
                http.clone(),
                #[cfg(test)]
                self.test_client.clone(),
                tx.clone(),
                ctx.clone(),
            );
        }

        ProfileSetupOutcome::KeepOpen
    }

    fn mc_token(&self) -> String {
        self.account
            .yggdrasil_token
            .as_ref()
            .map(|t| t.token.clone())
            .unwrap_or_default()
    }
}

pub(super) fn is_valid_profile_name(name: &str) -> bool {
    (3..=16).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[allow(clippy::too_many_arguments)]
fn spawn_name_check(
    request_id: u64,
    name: String,
    token: String,
    http: HttpConfig,
    #[cfg(test)] test_client: Option<reqwest::blocking::Client>,
    tx: mpsc::Sender<Event>,
    ctx: Context,
) {
    thread::spawn(move || {
        #[cfg(test)]
        let client_res = test_client
            .map(Ok)
            .unwrap_or_else(|| build_profile_client(&http));
        #[cfg(not(test))]
        let client_res = build_profile_client(&http);
        let result = client_res
            .and_then(|client| check_name_availability_with_client(&client, &token, &name));
        let _ = tx.send(Event::ProfileNameChecked {
            request_id,
            name,
            result,
        });
        ctx.request_repaint();
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_create_profile(
    request_id: u64,
    name: String,
    account: Account,
    root: std::path::PathBuf,
    http: HttpConfig,
    #[cfg(test)] test_client: Option<reqwest::blocking::Client>,
    tx: mpsc::Sender<Event>,
    ctx: Context,
) {
    thread::spawn(move || {
        #[cfg(test)]
        let result = match test_client {
            Some(client) => create_profile_with_client(&root, &client, account, &name),
            None => build_profile_client(&http)
                .and_then(|client| create_profile_with_client(&root, &client, account, &name)),
        };
        #[cfg(not(test))]
        let result = build_profile_client(&http)
            .and_then(|client| create_profile_with_client(&root, &client, account, &name));
        let _ = tx.send(Event::ProfileSetupFinished { request_id, result });
        ctx.request_repaint();
    });
}

fn build_profile_client(http: &HttpConfig) -> Result<reqwest::blocking::Client, String> {
    crate::system::http::streaming_client(Duration::from_secs(http.timeout_secs.max(1)))
        .map_err(|e| format!("Could not initialize HTTP client: {e}"))
}

fn parse_mojang_error(status: reqwest::StatusCode, body: &[u8]) -> String {
    if let Ok(val) = serde_json::from_slice::<Value>(body) {
        if let Some(msg) = val.get("errorMessage").and_then(Value::as_str)
            && !msg.trim().is_empty()
        {
            return msg.trim().to_owned();
        }
        if let Some(err) = val.get("error").and_then(Value::as_str)
            && !err.trim().is_empty()
        {
            return err.trim().to_owned();
        }
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return "Minecraft authentication expired (HTTP 401). Please refresh or sign in again.".into();
    }
    format!("Mojang services returned HTTP {status}.")
}

fn check_name_availability_with_client(
    client: &reqwest::blocking::Client,
    token: &str,
    name: &str,
) -> Result<NameAvailability, String> {
    if token.trim().is_empty() {
        return Err("Missing Minecraft authentication token.".into());
    }
    let base = endpoints::minecraft_name_available_url();
    let url = format!("{}/{name}/available", base.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(token.trim())
        .send()
        .map_err(|e| format!("Network error checking name availability: {e}"))?;
    let status = resp.status();
    let bytes = read_limited_bytes(resp, MAX_PROFILE_RESPONSE_BYTES, None)
        .map_err(|e| format!("Failed reading availability response: {e}"))?;
    if !status.is_success() {
        return Err(parse_mojang_error(status, &bytes));
    }
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid JSON from Minecraft name check: {e}"))?;
    match val.get("status").and_then(Value::as_str) {
        Some("AVAILABLE") => Ok(NameAvailability::Available),
        Some("DUPLICATE") => Ok(NameAvailability::Duplicate),
        Some("NOT_ALLOWED") => Ok(NameAvailability::NotAllowed),
        Some(other) => Err(format!("Unexpected name check status: {other}")),
        None => Err("Minecraft name check response missing status field.".into()),
    }
}

fn create_profile_with_client(
    root: &Path,
    client: &reqwest::blocking::Client,
    mut account: Account,
    name: &str,
) -> Result<Account, String> {
    let token = account
        .yggdrasil_token
        .as_ref()
        .map(|t| t.token.as_str())
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| "Missing Minecraft authentication token.".to_owned())?
        .to_owned();
    let url = endpoints::minecraft_profile_url();
    let resp = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(&token)
        .json(&json!({ "profileName": name }))
        .send()
        .map_err(|e| format!("Network error creating profile: {e}"))?;
    let status = resp.status();
    let bytes = read_limited_bytes(resp, MAX_PROFILE_RESPONSE_BYTES, None)
        .map_err(|e| format!("Failed reading profile creation response: {e}"))?;
    if !status.is_success() {
        return Err(parse_mojang_error(status, &bytes));
    }
    let created_profile = crate::skins::requests::parse_minecraft_profile_msa(&bytes).ok();
    if let Some(parsed) = &created_profile {
        account.uuid.clone_from(&parsed.id);
        account.username.clone_from(&parsed.name);
    }
    let cancel = AtomicBool::new(false);
    let _ = fetch_profile_and_skin_with_client(root, client, &mut account, &cancel);
    if !account.has_profile()
        && let Some(parsed) = created_profile
    {
        account.uuid = parsed.id;
        account.username = parsed.name;
        account.skin = Some(crate::system::auth::AccountSkin {
            texture_id: parsed.skin_id,
            name: String::new(),
            model: parsed.skin_variant.as_api_str().to_owned(),
            url: parsed.skin_url,
            cape_id: parsed.current_cape,
            path: None,
        });
    }
    if !account.has_profile() {
        return Err("Profile creation succeeded, but returned profile was incomplete.".into());
    }
    Ok(account)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use eframe::egui::{Pos2, RawInput, Rect, vec2};

    fn collect_texts(output: &egui::FullOutput) -> Vec<(String, Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
                }
                egui::Shape::Vec(items) => {
                    for item in items {
                        walk(item, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for c in &output.shapes {
            walk(&c.shape, &mut out);
        }
        out
    }

    #[test]
    fn profile_setup_errors_and_late_responses_preserve_the_current_input() {
        let mut state = ProfileSetupState::new(Account::default(), None);
        state.name_input = "CurrentName".into();
        state.availability = NameAvailability::Checking;
        state.availability_req_id = 5;
        state.on_name_checked(4, "OlderName", Ok(NameAvailability::Available));
        assert_eq!(state.availability, NameAvailability::Checking);
        state.on_name_checked(5, "CurrentName", Err("Name check failed".into()));
        assert_eq!(state.availability, NameAvailability::Error("Name check failed".into()));
        state.on_name_checked(5, "CurrentName", Ok(NameAvailability::NotAllowed));
        assert_eq!(state.availability, NameAvailability::NotAllowed);

        state.submitting = true;
        state.create_req_id = 6;
        assert!(state.on_profile_created(5, Ok(Account::default())).is_none());
        assert!(state.submitting);
        assert!(state.on_profile_created(6, Err("Profile service unavailable".into())).is_none());
        assert!(!state.submitting);
        assert_eq!(state.name_input, "CurrentName");
        assert_eq!(state.submit_error.as_deref(), Some("Profile service unavailable"));
    }

    #[test]
    fn profile_creation_keeps_the_account_key_and_resumes_the_waiting_instance() -> anyhow::Result<()> {
        use crate::auth::{self, AccountType, MinecraftEntitlement, StoredToken, Validity};
        use crate::instances::Store;
        use crate::ui::{Dialog, Launcher};
        use std::{fs, io::Write};

        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Profile resume fixture", "", "1.21.1", "grass")?;
        let mut config = fs::OpenOptions::new().append(true).open(instance.path.join("instance.cfg"))?;
        writeln!(config, "\nUseAccountForInstance=true\nInstanceAccountId=stable-fixture-key")?;
        fs::write(root.path().join("prism-rust.json"), r#"{"pre_load_cmd":"missing-test-hook"}"#)?;
        let account = auth::upsert_msa(root.path(), Account {
            id: "stable-fixture-key".into(),
            account_type: AccountType::Msa,
            entitlement: MinecraftEntitlement { owns_minecraft: true, can_play_minecraft: true, validity: Validity::Certain },
            yggdrasil_token: Some(StoredToken {
                token: "profile-fixture-token".into(),
                not_after: i64::MAX,
                ..Default::default()
            }),
            validity: Validity::Certain,
            ..Default::default()
        })?;
        let mut created = account.clone();
        created.uuid = "d8b446bb751145b6b9b6d21a1cdee701".into();
        created.username = "PlayerFixture".into();
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.set_active_account(account.account_key().to_owned());
        launcher.tx.send(Event::ProfileSetupFinished { request_id: 10, result: Ok(created.clone()) })?;
        launcher.events(&ctx);
        assert!(!auth::accounts(root.path())?[0].has_profile(), "A closed setup dialog must ignore a late response");
        assert!(launcher.active_launch.is_none());

        let pending = Some((instance.clone(), Some(LaunchTarget::World("Resume World".into()))));
        let mut state = ProfileSetupState::new(account, pending);
        state.submitting = true;
        state.create_req_id = 11;
        launcher.dialog = Some(Dialog::ProfileSetup(Box::new(state)));
        launcher.tx.send(Event::ProfileSetupFinished { request_id: 11, result: Ok(created) })?;
        launcher.events(&ctx);
        let resumed = launcher.active_launch.as_ref().map(|launch| (launch.instance_id.clone(), launch.account_key.clone()));
        launcher.test_cancel_and_wait_launch();
        assert_eq!(resumed, Some((instance.id.clone(), None)));
        assert_eq!(launcher.preferences.active_account, "stable-fixture-key");
        assert_eq!(auth::accounts(root.path())?.len(), 1);
        assert_eq!(auth::accounts(root.path())?[0].username, "PlayerFixture");
        assert_eq!(instance.launch_overrides()?.account_id.as_deref(), Some("stable-fixture-key"));
        Ok(())
    }

    #[test]
    fn profile_setup_dialog_validates_debounces_and_creates_profile() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let base_srv = base.clone();
        let post_hits = Arc::new(AtomicUsize::new(0));
        let post_hits_srv = post_hits.clone();

        let _server = thread::spawn(move || {
            let png = {
                let mut buf = Vec::new();
                let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([40, 120, 220, 255]));
                img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                    .unwrap();
                buf
            };
            while let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, content_type, body): (&str, &str, Vec<u8>) = if first_line
                    .starts_with("GET /minecraft/profile/name/GoodName/available")
                {
                    (
                        "200 OK",
                        "application/json",
                        br#"{"status":"AVAILABLE"}"#.to_vec(),
                    )
                } else if first_line.starts_with("GET /minecraft/profile/name/TakenName/available")
                {
                    (
                        "200 OK",
                        "application/json",
                        br#"{"status":"DUPLICATE"}"#.to_vec(),
                    )
                } else if first_line.starts_with("POST /minecraft/profile ") {
                    post_hits_srv.fetch_add(1, Ordering::Relaxed);
                    (
                        "200 OK",
                        "application/json",
                        format!(
                            r#"{{"id":"abcd0123","name":"GoodName","skins":[{{"id":"s1","state":"ACTIVE","url":"{base_srv}/skin.png","variant":"CLASSIC"}}],"capes":[]}}"#
                        )
                        .into_bytes(),
                    )
                } else if first_line.starts_with("GET /minecraft/profile ") {
                    (
                        "200 OK",
                        "application/json",
                        format!(
                            r#"{{"id":"abcd0123","name":"GoodName","skins":[{{"id":"s1","state":"ACTIVE","url":"{base_srv}/skin.png","variant":"CLASSIC"}}],"capes":[]}}"#
                        )
                        .into_bytes(),
                    )
                } else if first_line.starts_with("GET /skin.png ") {
                    ("200 OK", "image/png", png.clone())
                } else {
                    ("404 Not Found", "application/json", b"{}".to_vec())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        let name_url = format!("{base}/minecraft/profile/name/");
        let profile_url = format!("{base}/minecraft/profile");
        let _guard = crate::build_config::EnvVarGuard::set_many(&[
            ("PRISM_MC_NAME_AVAILABLE_URL", Some(name_url.as_str())),
            ("PRISM_MC_PROFILE_URL", Some(profile_url.as_str())),
        ]);

        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        let mut req_id = 1u64;
        let acct = Account {
            id: "msa-1".into(),
            account_type: crate::auth::AccountType::Msa,
            yggdrasil_token: Some(crate::auth::StoredToken {
                token: "mc-bearer".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut state = ProfileSetupState::new(acct, None);
        state.test_client = Some(crate::system::http::direct_test_client(Duration::from_secs(2)));

        assert!(!is_valid_profile_name("ab"));
        assert!(is_valid_profile_name("Good_Name_16"));

        // Verify TakenName marks Duplicate and disables OK.
        state.name_input = "TakenName".into();
        state.availability = NameAvailability::PendingDebounce;
        state.force_check_due_for_test();

        let http = crate::system::http::HttpConfig::default();
        let mut run = |state: &mut ProfileSetupState, events: Vec<egui::Event>| -> (ProfileSetupOutcome, egui::FullOutput) {
            let mut outcome = ProfileSetupOutcome::KeepOpen;
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(440.0, 260.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        outcome = state.show(ctx, ui, root.path(), &http, &tx, &mut req_id);
                    });
                },
            );
            (outcome, out)
        };

        let (_, _) = run(&mut state, vec![]);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Event::ProfileNameChecked {
                request_id,
                name,
                result,
            }) = rx.recv_timeout(Duration::from_millis(50))
            {
                state.on_name_checked(request_id, &name, result);
                break;
            }
        }
        assert_eq!(state.availability, NameAvailability::Duplicate);

        // Switch to GoodName after debounce -> Available -> OK enabled -> POST creates profile.
        state.name_input = "GoodName".into();
        state.availability = NameAvailability::PendingDebounce;
        state.force_check_due_for_test();
        let (_, _) = run(&mut state, vec![]);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Event::ProfileNameChecked {
                request_id,
                name,
                result,
            }) = rx.recv_timeout(Duration::from_millis(50))
            {
                state.on_name_checked(request_id, &name, result);
                break;
            }
        }
        assert_eq!(state.availability, NameAvailability::Available);

        let (_, out) = run(&mut state, vec![]);
        let texts = collect_texts(&out);
        let ok_pos = texts
            .iter()
            .find(|(t, _)| t == "OK")
            .map(|(_, r)| r.center())
            .expect("OK button must render");
        for pressed in [true, false] {
            let _ = run(
                &mut state,
                vec![
                    egui::Event::PointerMoved(ok_pos),
                    egui::Event::PointerButton {
                        pos: ok_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut final_outcome = ProfileSetupOutcome::KeepOpen;
        while Instant::now() < deadline {
            if let Ok(Event::ProfileSetupFinished { request_id, result }) =
                rx.recv_timeout(Duration::from_millis(50))
                && let Some(created) = state.on_profile_created(request_id, result)
            {
                let (outc, _) = run(&mut state, vec![]);
                final_outcome = outc;
                assert_eq!(created.username, "GoodName");
                break;
            }
        }
        assert_eq!(post_hits.load(Ordering::Relaxed), 1);
        assert!(matches!(
            final_outcome,
            ProfileSetupOutcome::Created { ref account, .. } if account.username == "GoodName"
        ));

        // Transient 404 on follow-up GET /minecraft/profile must still preserve created profile.
        drop(_guard);
        let srv404 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr404 = srv404.local_addr().unwrap();
        let profile_url_404 = format!("http://{addr404}/minecraft/profile");
        let _guard404 = crate::build_config::EnvVarGuard::set("PRISM_MC_PROFILE_URL", &profile_url_404);
        let h404 = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = srv404.accept().unwrap();
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, body) = if first_line.starts_with("POST /minecraft/profile ") {
                    ("200 OK", r#"{"id":"newuuid123","name":"FreshPlayer","skins":[],"capes":[]}"#)
                } else {
                    ("404 Not Found", r#"{"error":"NOT_FOUND"}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let client404 = crate::system::http::direct_test_client(Duration::from_secs(2));
        let acct404 = Account {
            id: "msa-404".into(),
            account_type: crate::auth::AccountType::Msa,
            yggdrasil_token: Some(crate::auth::StoredToken {
                token: "mc-bearer".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let created = create_profile_with_client(root.path(), &client404, acct404, "FreshPlayer")
            .expect("POST profile response should preserve created profile across follow-up 404");
        h404.join().unwrap();
        assert_eq!(created.uuid, "newuuid123");
        assert_eq!(created.username, "FreshPlayer");
    }
}
