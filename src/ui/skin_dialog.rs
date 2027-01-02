use crate::ui::localization::tr;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, ColorImage, Context, FontId, Key, Layout, Modifiers, Rect, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, WidgetType, pos2,
    vec2,
};

use super::skin_preview::SkinPreviewRenderer;
use super::widgets::{prism_checkbox, prism_radio, settings_group_box};
use super::{
    Artwork, MessageBoxIcon, MessageBoxResult, MessageBoxSpec, MessageBoxState, MessageButton,
    show_embedded_message_modal_with_enabled,
};
use crate::skins::list::{CapeOption, SkinList};
use crate::skins::model::{SkinArmModel, generate_cape_preview, load_skin_image, read_skin_png};
use crate::skins::requests::{DownloadedUserSkin, normalize_minecraft_texture_url};
use crate::system::auth::{self, Account, AccountCape, AccountSkin};

const CELL_WIDTH: f32 = 100.0;
const CELL_HEIGHT: f32 = 66.0;
const PREVIEW_ICON_SIZE: f32 = 36.0;
const GRID_SPACING: f32 = 5.0;
pub(super) const VIRTUAL_ACTIVE_SKIN_KEY: &str = "__msa_active_virtual__";

pub(super) enum SkinDialogOutcome {
    KeepOpen,
    AccountsChanged,
    Close { changed_accounts: bool },
    ImportUrl { request_id: u64, url: String },
    ImportUser { request_id: u64, username: String, capes_dir: Option<PathBuf> },
    SyncMsa {
        request_id: u64,
        account_key: String,
        png_bytes: Option<Vec<u8>>,
        model: SkinArmModel,
        cape_id: Option<String>,
    },
    ResetMsa {
        request_id: u64,
        account_key: String,
    },
    OpenFolder(PathBuf),
    Error {
        title: &'static str,
        icon: MessageBoxIcon,
        error: anyhow::Error,
    },
}

enum SkinSubModal {
    ConfirmDelete {
        name: String,
        msg_state: MessageBoxState,
    },
    Notice {
        id: &'static str,
        title: &'static str,
        icon: MessageBoxIcon,
        body: String,
        state: MessageBoxState,
    },
}

struct GalleryRename {
    original_name: String,
    draft: String,
    needs_focus: bool,
}

#[derive(Default)]
struct SkinEdits {
    model: Option<SkinArmModel>,
    cape_id: Option<String>,
}

const MAX_SKIN_THUMB_TEXTURES: usize = 256;
const MAX_SKIN_CAPE_TEXTURES: usize = 64;

pub(super) struct SkinManageState {
    pub(super) account_key: Option<String>,
    pub(super) account_is_msa: bool,
    pub(super) return_to_settings: bool,
    pub(super) list: SkinList,
    pub(super) virtual_active_skin: Option<crate::skins::model::SkinModel>,
    initial_skin_url: String,
    initial_skin_model: SkinArmModel,
    initial_skin_texture: Option<image::RgbaImage>,
    initial_cape_id: String,
    pub(super) pending_cape_id: String,
    pending_sync_gallery_name: Option<String>,
    pub(super) selected_key: Option<String>,
    // A default gallery preview must never trigger an implicit upload on OK.
    preview_only: bool,
    pub(super) active_skin_key: Option<String>,
    pub(super) capes: Vec<CapeOption>,
    pub(super) preview_elytra: bool,
    pub(super) url_input: String,
    pub(super) busy_request: Option<(u64, String)>,
    next_request_id: u64,
    last_scan: Instant,
    scroll_to_selection: bool,
    sub_modal: Option<SkinSubModal>,
    gallery_rename: Option<GalleryRename>,
    preview_renderer: SkinPreviewRenderer,
    skin_edits: HashMap<String, SkinEdits>,
    skin_rev: u64,
    cape_rev: u64,
    thumb_textures: crate::ui::browser_ui::IconCache<String, (u64, TextureHandle)>,
    cape_preview_textures: crate::ui::browser_ui::IconCache<(String, bool), TextureHandle>,
    cape_combo_textures: crate::ui::browser_ui::IconCache<(String, bool), TextureHandle>,
}

impl SkinManageState {
    #[cfg(test)]
    pub(in crate::ui) fn has_sub_modal(&self) -> bool {
        self.sub_modal.is_some()
    }

    pub(super) fn clear_busy_request(&mut self) {
        self.busy_request = None;
        self.pending_sync_gallery_name = None;
    }

    pub(super) fn open(
        skins_dir: PathBuf,
        account: Option<&Account>,
        return_to_settings: bool,
    ) -> anyhow::Result<Self> {
        let account_is_msa = account.is_some_and(|a| a.account_type == auth::AccountType::Msa);
        let list = SkinList::load(skins_dir, account)?;
        let selected_idx = list.selected_account_skin_index(account);
        let initial_skin_url = account
            .and_then(|a| a.skin.as_ref())
            .map(|s| s.url.clone())
            .unwrap_or_default();
        let initial_skin_model = account
            .and_then(|a| a.skin.as_ref())
            .map_or(SkinArmModel::Classic, |s| SkinArmModel::from_api_str(&s.model));
        let initial_cape_id = account
            .and_then(|a| a.skin.as_ref())
            .map(|s| s.cape_id.clone())
            .unwrap_or_default();
        let cached_path = account
            .and_then(|a| a.skin.as_ref())
            .and_then(|s| s.path.as_ref())
            .map(PathBuf::from);

        let mut virtual_active_skin = None;
        let (selected_key, active_skin_key) = if let Some(idx) = selected_idx
            && let Some(skin) = list.skins.get(idx)
        {
            let name = skin.name();
            (Some(name.clone()), Some(name))
        } else if account_is_msa {
            if let Some(path) = cached_path.clone()
                && let Ok(mut model) = crate::skins::model::SkinModel::from_path(path)
            {
                model.set_model(initial_skin_model);
                model.cape_id.clone_from(&initial_cape_id);
                model.url.clone_from(&initial_skin_url);
                virtual_active_skin = Some(model);
                (
                    Some(VIRTUAL_ACTIVE_SKIN_KEY.to_owned()),
                    Some(VIRTUAL_ACTIVE_SKIN_KEY.to_owned()),
                )
            } else {
                (list.skins.first().map(|s| s.name()), None)
            }
        } else {
            (list.skins.first().map(|s| s.name()), None)
        };
        let initial_skin_texture = if account_is_msa {
            virtual_active_skin
                .as_ref()
                .map(|skin| skin.texture.clone())
                .or_else(|| {
                    cached_path.as_deref().and_then(|path| load_skin_image(path).ok())
                })
                .or_else(|| selected_idx.map(|idx| list.skins[idx].texture.clone()))
        } else {
            None
        };
        let capes = list.load_capes(account);

        Ok(Self {
            account_key: account.map(|a| a.account_key().to_owned()),
            account_is_msa,
            return_to_settings,
            list,
            virtual_active_skin,
            initial_skin_url,
            initial_skin_model,
            initial_skin_texture,
            initial_cape_id: initial_cape_id.clone(),
            pending_cape_id: initial_cape_id,
            pending_sync_gallery_name: None,
            preview_only: account_is_msa && active_skin_key.is_none(),
            selected_key,
            active_skin_key,
            capes,
            preview_elytra: false,
            url_input: String::new(),
            busy_request: None,
            next_request_id: 1,
            last_scan: Instant::now(),
            scroll_to_selection: true,
            sub_modal: None,
            gallery_rename: None,
            preview_renderer: SkinPreviewRenderer::default(),
            skin_edits: HashMap::new(),
            skin_rev: 1,
            cape_rev: 1,
            thumb_textures: crate::ui::browser_ui::IconCache::new(MAX_SKIN_THUMB_TEXTURES),
            cape_preview_textures: crate::ui::browser_ui::IconCache::new(MAX_SKIN_CAPE_TEXTURES),
            cape_combo_textures: crate::ui::browser_ui::IconCache::new(MAX_SKIN_CAPE_TEXTURES),
        })
    }

    pub(super) fn on_url_imported(
        &mut self,
        request_id: u64,
        result: anyhow::Result<(Vec<u8>, String, String)>,
    ) -> Option<anyhow::Error> {
        if self
            .busy_request
            .as_ref()
            .is_some_and(|(active_id, _)| *active_id == request_id)
        {
            self.busy_request = None;
        }
        match result {
            Ok((bytes, stem, url)) => {
                match self
                    .list
                    .install_skin_bytes(&bytes, &stem, SkinArmModel::Classic, &url, "")
                {
                    Ok(name) => {
                        self.preview_import_if_empty(name);
                        self.url_input.clear();
                        None
                    }
                    Err(err) => Some(err),
                }
            }
            Err(err) => Some(err),
        }
    }

    pub(super) fn on_user_imported(
        &mut self,
        request_id: u64,
        username: &str,
        account: Option<&Account>,
        result: anyhow::Result<DownloadedUserSkin>,
    ) -> Option<anyhow::Error> {
        if self
            .busy_request
            .as_ref()
            .is_some_and(|(active_id, _)| *active_id == request_id)
        {
            self.busy_request = None;
        }
        match result {
            Ok(downloaded) => {
                let cape_id = if self.account_is_msa {
                    downloaded
                        .profile
                        .cape_url
                        .as_deref()
                        .and_then(|url| {
                            self.capes.iter().find(|cape| {
                                normalize_minecraft_texture_url(&cape.url) == url
                            })
                        })
                        .map_or("", |cape| cape.id.as_str())
                } else {
                    downloaded.cape_id.as_deref().unwrap_or("")
                };
                let stem = if downloaded.profile.name.trim().is_empty() {
                    username
                } else {
                    downloaded.profile.name.as_str()
                };
                match self.list.install_skin_bytes(
                    &downloaded.skin_png,
                    stem,
                    downloaded.profile.model,
                    &downloaded.profile.skin_url,
                    cape_id,
                ) {
                    Ok(name) => {
                        self.capes = self.list.load_capes(account);
                        self.cape_preview_textures.clear();
                        self.cape_combo_textures.clear();
                        self.cape_rev = self.cape_rev.wrapping_add(1);
                        self.select_skin(name);
                        self.url_input.clear();
                        None
                    }
                    Err(err) => Some(err),
                }
            }
            Err(err) => Some(err),
        }
    }

    fn preview_import_if_empty(&mut self, name: String) {
        if self.selected_key.is_none() {
            self.select_skin(name);
            self.preview_only = self.account_is_msa;
        }
    }

    pub(super) fn select_skin(&mut self, name: String) {
        self.preview_only = false;
        self.selected_key = Some(name);
        self.scroll_to_selection = true;
        self.skin_rev = self.skin_rev.wrapping_add(1);
    }

    fn rename_gallery_skin(
        &mut self,
        root: &std::path::Path,
        original_name: &str,
        draft: &str,
    ) -> anyhow::Result<bool> {
        use anyhow::Context as _;
        let original_path = self.list.get(original_name).context("Skin was not found")?.path.clone();
        let new_name = self.list.rename_skin(original_name, draft)?;
        if new_name == original_name {
            return Ok(false);
        }
        let renamed_path = &self.list.get(&new_name).context("Renamed skin was not found")?.path;
        let changed = match auth::rename_account_skin_file(root, &original_path, renamed_path) {
            Ok(changed) => changed,
            Err(error) => {
                self.list.rename_skin_file(&new_name, original_path)
                    .with_context(|| format!("Could not restore skin after updating accounts failed: {error:#}"))?;
                return Err(error);
            }
        };
        if self.active_skin_key.as_deref() == Some(original_name) {
            self.active_skin_key = Some(new_name.clone());
        }
        if let Some(edit) = self.skin_edits.remove(original_name) {
            self.skin_edits.insert(new_name.clone(), edit);
        }
        self.thumb_textures.remove(original_name);
        let preview_only = self.preview_only;
        self.select_skin(new_name);
        self.preview_only = preview_only;
        Ok(changed)
    }

    fn bump_skin_rev(&mut self, key: &str) {
        self.thumb_textures.remove(key);
        self.skin_rev = self.skin_rev.wrapping_add(1);
    }

    fn edit_skin_model(&mut self, key: &str, model: SkinArmModel) {
        if let Some(skin) = self.skin_by_key_mut(key) {
            skin.set_model(model);
            self.preview_only = false;
            if key != VIRTUAL_ACTIVE_SKIN_KEY {
                self.skin_edits.entry(key.to_owned()).or_default().model = Some(model);
            }
            self.bump_skin_rev(key);
        }
    }

    fn edit_skin_cape(&mut self, key: &str, cape_id: String) {
        if let Some(skin) = self.skin_by_key_mut(key) {
            skin.cape_id.clone_from(&cape_id);
            if key != VIRTUAL_ACTIVE_SKIN_KEY {
                self.skin_edits.entry(key.to_owned()).or_default().cape_id = Some(cape_id);
            }
            self.cape_rev = self.cape_rev.wrapping_add(1);
        }
    }

    fn reconcile_disk(&mut self, account: Option<&Account>) {
        if self.last_scan.elapsed() < Duration::from_secs(2) || self.busy_request.is_some() {
            return;
        }
        self.last_scan = Instant::now();
        let Ok(mut refreshed) = SkinList::load(self.list.dir.clone(), account) else {
            return;
        };
        self.skin_edits.retain(|name, edit| {
            let Some(skin) = refreshed.get_mut(name) else {
                return false;
            };
            if let Some(model) = edit.model {
                skin.set_model(model);
            }
            if let Some(cape) = &edit.cape_id {
                skin.cape_id.clone_from(cape);
            }
            true
        });
        if self.list.skins != refreshed.skins {
            self.list = refreshed;
            self.thumb_textures.clear();
            self.skin_rev = self.skin_rev.wrapping_add(1);
            if self
                .selected_key
                .as_deref()
                .is_some_and(|key| self.skin_by_key(key).is_none())
            {
                self.preview_only = self.account_is_msa && self.virtual_active_skin.is_none();
                self.selected_key = if self.virtual_active_skin.is_some() {
                    Some(VIRTUAL_ACTIVE_SKIN_KEY.to_owned())
                } else {
                    self.list.skins.first().map(|skin| skin.name())
                };
            }
        }
    }

    fn texture_for_skin_thumb(&mut self, ctx: &Context, key: &str) -> Option<TextureHandle> {
        if let Some((rev, tex)) = self.thumb_textures.get(key)
            && *rev == self.skin_rev
        {
            return Some(tex.clone());
        }
        let skin = self.skin_by_key(key)?;
        let rgba = &skin.preview;
        let image = ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            rgba.as_raw(),
        );
        let tex = ctx.load_texture(
            format!("skin_thumb_{key}"),
            image,
            TextureOptions::NEAREST,
        );
        self.thumb_textures
            .insert(key.to_owned(), (self.skin_rev, tex.clone()));
        Some(tex)
    }

    fn cape_preview_texture(
        &mut self,
        ctx: &Context,
        cape_id: &str,
        elytra: bool,
        combo: bool,
    ) -> Option<TextureHandle> {
        let key = (cape_id.to_owned(), elytra);
        let cache = if combo {
            &mut self.cape_combo_textures
        } else {
            &mut self.cape_preview_textures
        };
        if let Some(tex) = cache.get(&key) {
            return Some(tex.clone());
        }
        let cape = self.capes.iter().find(|c| c.id == cape_id)?;
        let img = cape.image.as_ref()?;
        let cropped = generate_cape_preview(img, elytra);
        let color = ColorImage::from_rgba_unmultiplied(
            [cropped.width() as usize, cropped.height() as usize],
            cropped.as_raw(),
        );
        let tex = ctx.load_texture(
            format!("cape_preview_{cape_id}_{elytra}_{combo}"),
            color,
            TextureOptions::NEAREST,
        );
        cache.insert(key, tex.clone());
        Some(tex)
    }

    fn alloc_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);
        id
    }

    fn skin_by_key(&self, key: &str) -> Option<&crate::skins::model::SkinModel> {
        if key == VIRTUAL_ACTIVE_SKIN_KEY {
            self.virtual_active_skin.as_ref()
        } else {
            self.list.get(key)
        }
    }

    fn skin_by_key_mut(&mut self, key: &str) -> Option<&mut crate::skins::model::SkinModel> {
        if key == VIRTUAL_ACTIVE_SKIN_KEY {
            self.virtual_active_skin.as_mut()
        } else {
            self.list.get_mut(key)
        }
    }

    fn effective_cape_id<'a>(&'a self, cape_id: &'a str) -> &'a str {
        if self.account_is_msa
            && !cape_id.is_empty()
            && !self.capes.iter().any(|cape| cape.id == cape_id)
        {
            &self.initial_cape_id
        } else {
            cape_id
        }
    }

    pub(super) fn on_msa_skin_synced(
        &mut self,
        request_id: u64,
        result: std::result::Result<Account, crate::system::msa::MsaSkinSyncError>,
    ) -> Option<(
        std::result::Result<Account, crate::system::msa::MsaSkinSyncError>,
        Option<String>,
    )> {
        if self.busy_request.as_ref().is_some_and(|(id, _)| *id == request_id) {
            self.busy_request = None;
            let synced_name = self.pending_sync_gallery_name.take();
            Some((result, synced_name))
        } else {
            None
        }
    }

    pub(super) fn on_cape_downloaded(
        &mut self,
        cape_id: &str,
        path: PathBuf,
        image: image::RgbaImage,
    ) {
        let mut updated = false;
        for cape in &mut self.capes {
            if cape.id == cape_id {
                cape.path = Some(path.clone());
                cape.image = Some(image.clone());
                updated = true;
            }
        }
        if updated {
            self.cape_rev = self.cape_rev.wrapping_add(1);
            self.cape_preview_textures.clear();
            self.cape_combo_textures.clear();
        }
    }

    fn submit_accept(&mut self, root: &std::path::Path) -> SkinDialogOutcome {
        if !self.account_is_msa {
            return match self.apply_selected_to_account(root) {
                Ok(changed) => SkinDialogOutcome::Close {
                    changed_accounts: changed,
                },
                Err(err) => SkinDialogOutcome::Error {
                    title: "Skin Upload",
                    icon: MessageBoxIcon::Warning,
                    error: err,
                },
            };
        }
        if let Err(err) = self.list.save() {
            return SkinDialogOutcome::Error {
                title: "Skin Upload",
                icon: MessageBoxIcon::Warning,
                error: err,
            };
        }
        let Some(account_key) = self.account_key.clone() else {
            return SkinDialogOutcome::Close {
                changed_accounts: false,
            };
        };
        let Some(key) = self.selected_key.clone().filter(|_| !self.preview_only) else {
            if self.pending_cape_id != self.initial_cape_id {
                let request_id = self.alloc_request_id();
                self.pending_sync_gallery_name = None;
                self.busy_request =
                    Some((request_id, "Syncing cape with Minecraft services...".into()));
                return SkinDialogOutcome::SyncMsa {
                    request_id,
                    account_key,
                    png_bytes: None,
                    model: self.initial_skin_model,
                    cape_id: Some(self.pending_cape_id.clone()),
                };
            }
            return SkinDialogOutcome::Close {
                changed_accounts: false,
            };
        };
        let Some(skin) = self.skin_by_key(&key).cloned() else {
            return SkinDialogOutcome::Close {
                changed_accounts: false,
            };
        };
        let same_skin_source = key == VIRTUAL_ACTIVE_SKIN_KEY
            || (!self.initial_skin_url.is_empty()
                && normalize_minecraft_texture_url(&skin.url)
                    == normalize_minecraft_texture_url(&self.initial_skin_url));
        let texture_changed = self
            .initial_skin_texture
            .as_ref()
            .is_some_and(|initial| *initial != skin.texture);
        let need_skin_upload =
            !same_skin_source || skin.model != self.initial_skin_model || texture_changed;
        let cape_id = self.effective_cape_id(&skin.cape_id);
        let changed_cape = (cape_id != self.initial_cape_id).then(|| cape_id.to_owned());
        if !need_skin_upload && changed_cape.is_none() {
            return SkinDialogOutcome::Close {
                changed_accounts: false,
            };
        }
        let png_bytes = if need_skin_upload {
            match read_skin_png(&skin.path) {
                Ok(bytes) => Some(bytes),
                Err(err) => {
                    return SkinDialogOutcome::Error {
                        title: "Skin Upload",
                        icon: MessageBoxIcon::Warning,
                        error: err.context("Read selected skin PNG"),
                    };
                }
            }
        } else {
            None
        };
        let request_id = self.alloc_request_id();
        self.pending_sync_gallery_name = (key != VIRTUAL_ACTIVE_SKIN_KEY).then_some(key);
        self.busy_request = Some((request_id, "Syncing skin with Minecraft services...".into()));
        SkinDialogOutcome::SyncMsa {
            request_id,
            account_key,
            png_bytes,
            model: skin.model,
            cape_id: changed_cape,
        }
    }

    fn apply_selected_to_account(&mut self, root: &std::path::Path) -> anyhow::Result<bool> {
        self.list.save()?;
        let Some(uuid) = &self.account_key else {
            return Ok(false);
        };
        let Some(key) = &self.selected_key else {
            return Ok(false);
        };
        let Some(skin) = self.list.get(key) else {
            return Ok(false);
        };
        let clean_path = crate::instances::components::strip_windows_verbatim(skin.path.clone());
        let account_skin = AccountSkin {
            texture_id: String::new(),
            name: skin.name(),
            model: skin.model.as_api_str().to_owned(),
            url: skin.url.clone(),
            cape_id: skin.cape_id.clone(),
            path: Some(clean_path.to_string_lossy().into_owned()),
        };
        let capes: Vec<AccountCape> = self
            .capes
            .iter()
            .filter(|c| !c.id.is_empty())
            .map(|c| AccountCape {
                id: c.id.clone(),
                alias: c.alias.clone(),
                url: c.url.clone(),
                path: c
                    .path
                    .as_ref()
                    .and_then(|p| p.strip_prefix(&self.list.dir).ok())
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default(),
            })
            .collect();
        auth::set_account_skin(root, uuid, Some(account_skin), Some(capes))?;
        Ok(true)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        artwork: &mut Artwork,
        root: &std::path::Path,
        account: Option<&Account>,
        body_height: f32,
    ) -> SkinDialogOutcome {
        self.reconcile_disk(account);
        if self.busy_request.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(80));
        }
        ui.ctx().request_repaint_after(Duration::from_secs(2));

        let ctx = ui.ctx().clone();
        let dark = ui.visuals().dark_mode;
        let busy = self.busy_request.is_some();
        let mut outcome = SkinDialogOutcome::KeepOpen;

        let total_h = body_height.min(ui.available_height()).max(360.0);
        let footer_h = 32.0_f32;
        let split_h = (total_h - footer_h - 8.0).max(260.0);
        let total_w = ui.available_width().max(480.0);
        let left_w = ((total_w - 8.0) * (3.0 / 11.0)).clamp(210.0, 290.0);
        let right_w = (total_w - left_w - 8.0).max(220.0);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            // Left column: 3D preview + Model + Cape (matches SkinManageDialog.ui stretch="2,1,3")
            ui.allocate_ui_with_layout(
                vec2(left_w, split_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(left_w);
                    ui.set_max_width(left_w);
                    ui.set_min_height(split_h);
                    ui.set_max_height(split_h);
                    ui.spacing_mut().item_spacing.y = 6.0;

                    let model_h = 56.0_f32;
                    let cape_h = (split_h * 0.42).clamp(180.0, 290.0);
                    let preview_h = (split_h - model_h - cape_h - 12.0).max(120.0);

                    // Interactive 3D preview
                    let (selected_tex, selected_slim, selected_cape_id) = self
                        .selected_key
                        .as_deref()
                        .and_then(|k| self.skin_by_key(k))
                        .map_or(
                            (None, false, self.pending_cape_id.clone()),
                            |s| (
                                Some(s.texture.clone()),
                                s.model.is_slim(),
                                if self.preview_only { self.pending_cape_id.clone() }
                                else { self.effective_cape_id(&s.cape_id).to_owned() },
                            ),
                        );
                    let selected_cape_img = (!selected_cape_id.is_empty())
                        .then(|| {
                            self.capes
                                .iter()
                                .find(|c| c.id == selected_cape_id)
                                .and_then(|c| c.image.as_ref())
                        })
                        .flatten()
                        .cloned();

                    let (preview_rect, preview_resp) = ui.allocate_exact_size(
                        vec2(left_w, preview_h),
                        Sense::click_and_drag(),
                    );
                    if ui.is_enabled() && !ui.is_sizing_pass() {
                        ui.input(|input| self.preview_renderer.orbit(preview_rect, &input.events));
                    }
                    if preview_resp.double_clicked_by(egui::PointerButton::Primary) {
                        self.preview_renderer.reset_camera();
                    }
                    if preview_resp.hovered() {
                        let scroll_y = ui.input(|i| i.raw_scroll_delta.y);
                        let points_per_step = ctx.options(|options| options.line_scroll_speed);
                        if scroll_y != 0.0 && points_per_step > 0.0 {
                            self.preview_renderer.zoom(scroll_y / points_per_step);
                        }
                    }

                    let px_w = (preview_rect.width() * ctx.pixels_per_point()).round() as usize;
                    let px_h = (preview_rect.height() * ctx.pixels_per_point()).round() as usize;
                    let tex = self.preview_renderer.render_texture(
                        &ctx,
                        selected_tex.as_ref(),
                        self.skin_rev,
                        selected_slim,
                        selected_cape_img.as_ref(),
                        self.cape_rev,
                        self.preview_elytra,
                        dark,
                        px_w,
                        px_h,
                    );
                    ui.painter().image(
                        tex.id(),
                        preview_rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    ui.painter().rect_stroke(
                        preview_rect,
                        2.0,
                        ui.visuals().widgets.noninteractive.bg_stroke,
                        StrokeKind::Inside,
                    );
                    preview_resp.on_hover_text(tr("Drag to rotate • Scroll to zoom • Double-click to reset view"));

                    // Model radio group
                    settings_group_box(ui, "Model", |ui| {
                        let mut current_model = self
                            .selected_key
                            .as_deref()
                            .and_then(|k| self.skin_by_key(k))
                            .map_or(SkinArmModel::Classic, |s| s.model);
                        let has_skin = self.selected_key.is_some();
                        ui.add_enabled_ui(has_skin && !busy, |ui| {
                            ui.horizontal(|ui| {
                                let slim_x = ui.cursor().left() + ui.available_width() * 0.5;
                                let changed_classic = prism_radio(
                                    ui,
                                    &mut current_model,
                                    SkinArmModel::Classic,
                                    "Classic",
                                )
                                .changed();
                                ui.add_space((slim_x - ui.cursor().left()).max(0.0));
                                let changed_slim = prism_radio(
                                    ui,
                                    &mut current_model,
                                    SkinArmModel::Slim,
                                    "Slim",
                                )
                                .changed();
                                if (changed_classic || changed_slim)
                                    && let Some(key) = self.selected_key.clone()
                                {
                                    self.edit_skin_model(&key, current_model);
                                }
                            });
                        });
                    });

                    // Cape & Elytra group (fills remaining left-column height flush with right list)
                    let cape_outer_h = ui.available_height().max(138.0);
                    settings_group_box(ui, "Cape", |ui| {
                        let cape_inner_h = (cape_outer_h - 26.0).max(110.0);
                        let cape_inner_w = ui.available_width().max(120.0);
                        ui.set_min_height(cape_inner_h);
                        ui.set_max_height(cape_inner_h);
                        prism_checkbox(ui, &mut self.preview_elytra, "Preview Elytra");

                        let mut active_cape_id = self
                            .selected_key
                            .as_deref()
                            .filter(|_| !self.preview_only)
                            .and_then(|k| self.skin_by_key(k))
                            .map_or_else(
                                || self.pending_cape_id.clone(),
                                |s| self.effective_cape_id(&s.cape_id).to_owned(),
                            );

                        let selected_label = if active_cape_id.is_empty() {
                            "No Cape".to_owned()
                        } else {
                            self.capes
                                .iter()
                                .find(|c| c.id == active_cape_id)
                                .map_or_else(|| active_cape_id.clone(), |c| c.alias.clone())
                        };
                        let hover_label = selected_label.clone();

                        let prev_cape = active_cape_id.clone();
                        let preview_elytra = self.preview_elytra;
                        let combo_resp = ui
                            .add_enabled_ui(!busy && (self.selected_key.is_some() || self.account_is_msa), |ui| {
                                let combo_w = cape_inner_w.min(ui.available_width()).max(100.0);
                                let popup_w = combo_w.max(200.0);
                                egui::ComboBox::from_id_salt("skin_cape_combo")
                                    .selected_text(selected_label)
                                    .width(combo_w)
                                    .truncate()
                                    .show_ui(ui, |ui| {
                                        ui.set_max_width(popup_w);
                                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                        ui.selectable_value(
                                            &mut active_cape_id,
                                            String::new(),
                                            "No Cape",
                                        );
                                        for idx in 0..self.capes.len() {
                                            let (cid, alias, has_img) = {
                                                let cape = &self.capes[idx];
                                                (cape.id.clone(), cape.alias.clone(), cape.image.is_some())
                                            };
                                            let thumb = if has_img {
                                                self.cape_preview_texture(
                                                    &ctx,
                                                    &cid,
                                                    preview_elytra,
                                                    true,
                                                )
                                            } else {
                                                None
                                            };
                                            ui.horizontal(|ui| {
                                                if let Some(tex) = thumb {
                                                    let sz = tex.size_vec2();
                                                    let scale = 18.0 / sz.y.max(1.0);
                                                    ui.image((tex.id(), sz * scale));
                                                }
                                                ui.selectable_value(
                                                    &mut active_cape_id,
                                                    cid,
                                                    &alias,
                                                )
                                                .on_hover_text(&alias);
                                            });
                                        }
                                    })
                                    .response
                            })
                            .inner;
                        if hover_label.len() > 18 {
                            combo_resp.on_hover_text(hover_label);
                        }

                        if active_cape_id != prev_cape {
                            if let Some(key) = self.selected_key.clone().filter(|_| !self.preview_only) {
                                self.edit_skin_cape(&key, active_cape_id.clone());
                            } else if self.account_is_msa {
                                self.pending_cape_id = active_cape_id.clone();
                                self.cape_rev = self.cape_rev.wrapping_add(1);
                            }
                        }

                        ui.add_space(6.0);
                        let remaining_h = (cape_inner_h - 60.0).max(52.0);
                        ui.allocate_ui_with_layout(
                            vec2(cape_inner_w, remaining_h),
                            Layout::centered_and_justified(egui::Direction::TopDown),
                            |ui| {
                                if !active_cape_id.is_empty()
                                    && let Some(tex) = self.cape_preview_texture(
                                        &ctx,
                                        &active_cape_id,
                                        self.preview_elytra,
                                        false,
                                    )
                                {
                                    let max_w = (cape_inner_w - 8.0).max(40.0);
                                    let max_h = remaining_h.max(48.0);
                                    let sz = tex.size_vec2();
                                    let scale = (max_w / sz.x.max(1.0)).min(max_h / sz.y.max(1.0));
                                    ui.image((tex.id(), sz * scale));
                                }
                            },
                        );
                    });
                },
            );

            // Right column: skin icon grid matching QListView::IconMode
            let list_frame = egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(2);
            list_frame.show(ui, |ui| {
                ui.set_width(right_w);
                ui.set_min_height(split_h);
                ui.set_max_height(split_h);

                let grid_id = ui.make_persistent_id("skin_manage_grid");
                let mut skin_keys: Vec<String> = Vec::new();
                if self.virtual_active_skin.is_some() {
                    skin_keys.push(VIRTUAL_ACTIVE_SKIN_KEY.to_owned());
                }
                skin_keys.extend(self.list.skins.iter().map(|s| s.name()));
                let mut rename_requested = None;
                let mut rename_finished = None;
                let mut delete_requested = None;
                let mut accepted_double_click = false;

                let scroll = egui::ScrollArea::vertical()
                    .id_salt(grid_id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if skin_keys.is_empty() {
                            ui.allocate_ui_with_layout(
                                vec2(right_w - 8.0, (split_h - 16.0).max(100.0)),
                                Layout::centered_and_justified(egui::Direction::TopDown),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(
                                            tr("No skins in folder.\nUse Import File, Import URL, Import user, or drop a 64x64 / 64x32 PNG here."),
                                        )
                                        .color(ui.visuals().weak_text_color()),
                                    );
                                },
                            );
                            return;
                        }

                        egui::Frame::new().inner_margin(5.0).show(ui, |ui| {
                            ui.spacing_mut().item_spacing = vec2(GRID_SPACING, GRID_SPACING);
                            let cols = ((ui.available_width() + GRID_SPACING)
                                / (CELL_WIDTH + GRID_SPACING))
                                .floor()
                                .max(1.0) as usize;
                            for (row_idx, row) in skin_keys.chunks(cols).enumerate() {
                                ui.horizontal(|ui| {
                                    for (col_idx, key) in row.iter().enumerate() {
                                        let (rect, _) = ui.allocate_exact_size(
                                            vec2(CELL_WIDTH, CELL_HEIGHT),
                                            Sense::hover(),
                                        );
                                        let id = grid_id.with(key);
                                        let resp = ui.interact(rect, id, Sense::click());
                                        let is_selected = self.selected_key.as_deref() == Some(key);
                                        if is_selected
                                            && self.scroll_to_selection
                                            && !ui.is_sizing_pass()
                                        {
                                            ui.scroll_to_rect(rect, None);
                                            if ui.memory(|m| m.focused().is_none()) {
                                                resp.request_focus();
                                            }
                                            self.scroll_to_selection = false;
                                        }
                                        if ui.is_enabled()
                                            && !busy
                                            && self.sub_modal.is_none()
                                            && resp.has_focus()
                                        {
                                            ui.memory_mut(|m| {
                                                m.set_focus_lock_filter(
                                                    id,
                                                    egui::EventFilter {
                                                        horizontal_arrows: true,
                                                        vertical_arrows: true,
                                                        ..Default::default()
                                                    },
                                                );
                                            });
                                            let index = row_idx * cols + col_idx;
                                            if let Some(next_idx) =
                                                grid_arrow_target(ui, index, cols, skin_keys.len())
                                            {
                                                let next = skin_keys[next_idx].clone();
                                                self.select_skin(next.clone());
                                                ui.memory_mut(|m| {
                                                    m.request_focus(grid_id.with(&next));
                                                });
                                            }
                                        }
                                        if resp.clicked() {
                                            resp.request_focus();
                                            self.select_skin(key.clone());
                                            if resp.double_clicked() && !busy && self.gallery_rename.is_none() {
                                                accepted_double_click = true;
                                            }
                                        }
                                        let is_virtual = key == VIRTUAL_ACTIVE_SKIN_KEY;
                                        if !is_virtual {
                                            resp.context_menu(|ui| {
                                                if self.selected_key.as_ref() != Some(key) {
                                                    self.select_skin(key.clone());
                                                    self.preview_only = self.account_is_msa;
                                                }
                                                if ui.add(egui::Button::new(tr("Rename Skin")).shortcut_text("F2")).clicked() {
                                                    rename_requested = Some(key.clone());
                                                    ui.close_menu();
                                                }
                                                if ui.button(tr("Delete Skin")).clicked() {
                                                    delete_requested = Some(key.clone());
                                                    ui.close_menu();
                                                }
                                            });
                                        }

                                        let display_name = if is_virtual { "Current Skin" } else { key.as_str() };
                                        resp.widget_info(|| {
                                            WidgetInfo::selected(
                                                WidgetType::SelectableLabel,
                                                true,
                                                is_selected,
                                                display_name,
                                            )
                                        });

                                        if ui.is_rect_visible(rect) {
                                            let renaming = self.gallery_rename.as_ref()
                                                .is_some_and(|edit| &edit.original_name == key);
                                            let thumb = self.texture_for_skin_thumb(&ctx, key);
                                            draw_skin_cell(
                                                ui,
                                                rect,
                                                if renaming { "" } else { display_name },
                                                thumb.as_ref(),
                                                is_selected,
                                                resp.hovered(),
                                                resp.has_focus(),
                                            );
                                            if let Some(edit) = &mut self.gallery_rename
                                                && renaming && !busy && ui.is_enabled()
                                            {
                                                let field = Rect::from_min_max(
                                                    pos2(rect.left() + 3.0, rect.bottom() - 22.0),
                                                    pos2(rect.right() - 3.0, rect.bottom() - 2.0),
                                                );
                                                let response = ui.put(field, egui::TextEdit::singleline(&mut edit.draft)
                                                    .id(id.with("rename")).desired_width(field.width()));
                                                if edit.needs_focus && !ui.is_sizing_pass() {
                                                    response.request_focus();
                                                    edit.needs_focus = false;
                                                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                                                    rename_finished = Some(false);
                                                } else if response.lost_focus()
                                                    || (response.has_focus() && ui.input(|input| input.key_pressed(Key::Enter)))
                                                {
                                                    rename_finished = Some(true);
                                                }
                                            }
                                        }
                                        resp.on_hover_text(key);
                                    }
                                });
                            }
                        });
                    });

                // Drag & drop local PNGs onto list view
                let dropped = if ui.is_enabled() && !busy && self.sub_modal.is_none() {
                    ui.input_mut(|input| {
                        if input
                            .pointer
                            .hover_pos()
                            .is_some_and(|p| scroll.inner_rect.contains(p))
                        {
                            std::mem::take(&mut input.raw.dropped_files)
                                .into_iter()
                                .filter_map(|item| item.path)
                                .collect::<Vec<_>>()
                        } else {
                            Vec::new()
                        }
                    })
                } else {
                    Vec::new()
                };
                if !dropped.is_empty() && !busy {
                    let mut last_added = None;
                    for path in dropped {
                        match self.list.install_skin(&path, None) {
                            Ok(name) => last_added = Some(name),
                            Err(err) => {
                                outcome = SkinDialogOutcome::Error {
                                    title: "Selected file is not a valid skin",
                                    icon: MessageBoxIcon::Critical,
                                    error: err,
                                };
                            }
                        }
                    }
                    if let Some(name) = last_added {
                        self.select_skin(name);
                    }
                }

                // Keyboard F2 / Delete shortcuts on skin grid when sub-modal & text inputs are idle
                if ui.is_enabled()
                    && self.sub_modal.is_none()
                    && !busy
                    && let Some(sel) = self.selected_key.clone()
                    && sel != VIRTUAL_ACTIVE_SKIN_KEY
                    && self.gallery_rename.is_none()
                    && ui.memory(|m| m.has_focus(grid_id.with(&sel)))
                {
                    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F2)) {
                        rename_requested = Some(sel);
                    } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
                        delete_requested = Some(sel);
                    }
                }

                if let Some(commit) = rename_finished
                    && let Some(edit) = self.gallery_rename.take()
                {
                    if commit {
                        match self.rename_gallery_skin(root, &edit.original_name, &edit.draft) {
                            Ok(true) => outcome = SkinDialogOutcome::AccountsChanged,
                            Ok(false) => {},
                            Err(error) => outcome = SkinDialogOutcome::Error {
                                title: "Rename Skin", icon: MessageBoxIcon::Warning, error,
                            },
                        }
                    }
                    // A renamed tile gets a new widget ID on the next frame.
                    // Restore focus when the gallery has registered that tile.
                    ui.memory_mut(|memory| {
                        memory.surrender_focus(grid_id.with(&edit.original_name).with("rename"));
                    });
                    self.scroll_to_selection = true;
                    ui.ctx().request_repaint();
                }
                if let Some(name) = rename_requested {
                    self.gallery_rename = Some(GalleryRename {
                        original_name: name.clone(),
                        draft: name,
                        needs_focus: true,
                    });
                } else if let Some(name) = delete_requested {
                    if self.active_skin_key.as_deref() == Some(name.as_str()) {
                        self.sub_modal = Some(SkinSubModal::Notice {
                            id: "skin_delete_in_use",
                            title: "Delete error",
                            icon: MessageBoxIcon::Warning,
                            body: "Can not delete skin that is in use.".into(),
                            state: MessageBoxState::default(),
                        });
                    } else {
                        self.sub_modal = Some(SkinSubModal::ConfirmDelete {
                            name,
                            msg_state: MessageBoxState::default(),
                        });
                    }
                } else if accepted_double_click {
                    outcome = self.submit_accept(root);
                }
            });
        });

        ui.add_space(6.0);

        // Bottom controls row matching SkinManageDialog.ui:
        // Open Folder | Reset Skin | [URL/user input] | Import URL | Import user | Import File | Cancel | OK
        ui.allocate_ui_with_layout(
            vec2(total_w, footer_h),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.button(tr("Open Folder")).clicked() {
                    outcome = SkinDialogOutcome::OpenFolder(self.list.dir.clone());
                }
                if ui.add_enabled(!busy, egui::Button::new(tr("Reset Skin"))).clicked() {
                    if let Some(uuid) = &self.account_key {
                        if self.account_is_msa {
                            let account_key = uuid.clone();
                            let request_id = self.alloc_request_id();
                            self.busy_request =
                                Some((request_id, "Resetting active skin...".into()));
                            outcome = SkinDialogOutcome::ResetMsa {
                                request_id,
                                account_key,
                            };
                        } else {
                            match auth::set_account_skin(root, uuid, None, None) {
                                Ok(_) => {
                                    outcome = SkinDialogOutcome::Close {
                                        changed_accounts: true,
                                    };
                                }
                                Err(err) => {
                                    outcome = SkinDialogOutcome::Error {
                                        title: "Skin Delete",
                                        icon: MessageBoxIcon::Warning,
                                        error: err,
                                    };
                                }
                            }
                        }
                    } else {
                        outcome = SkinDialogOutcome::Close {
                            changed_accounts: false,
                        };
                    }
                }

                let right_buttons_w = 435.0_f32;
                let input_w = (ui.available_width() - right_buttons_w).max(110.0);
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.url_input)
                        .desired_width(input_w),
                );

                if ui
                    .add_enabled(!busy, egui::Button::new(tr("Import URL")))
                    .clicked()
                {
                    let req_id = self.next_request_id;
                    self.next_request_id += 1;
                    self.busy_request = Some((req_id, "Importing skin from URL…".into()));
                    outcome = SkinDialogOutcome::ImportUrl {
                        request_id: req_id,
                        url: self.url_input.trim().to_owned(),
                    };
                }
                if ui
                    .add_enabled(!busy, egui::Button::new(tr("Import user")))
                    .clicked() && !self.url_input.trim().is_empty()
                {
                    let req_id = self.next_request_id;
                    self.next_request_id += 1;
                    self.busy_request = Some((req_id, "Looking up player skin…".into()));
                    outcome = SkinDialogOutcome::ImportUser {
                        request_id: req_id,
                        username: self.url_input.trim().to_owned(),
                        capes_dir: (!self.account_is_msa).then(|| self.list.capes_dir()),
                    };
                }
                if ui
                    .add_enabled(!busy, egui::Button::new(tr("Import File")))
                    .clicked()
                    && let Some(paths) = rfd::FileDialog::new()
                        .set_title("Select Skin Texture")
                        .add_filter("PNG Images", &["png"])
                        .pick_files()
                {
                    let mut last_added = None;
                    for path in paths {
                        match self.list.install_skin(&path, None) {
                            Ok(name) => last_added = Some(name),
                            Err(err) => {
                                outcome = SkinDialogOutcome::Error {
                                    title: "Selected file is not a valid skin",
                                    icon: MessageBoxIcon::Critical,
                                    error: err,
                                };
                            }
                        }
                    }
                    if let Some(name) = last_added {
                        self.preview_import_if_empty(name);
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if cfg!(target_os = "macos") {
                        if ui.add_enabled(!busy, egui::Button::new(tr("Cancel"))).clicked() {
                            outcome = SkinDialogOutcome::Close {
                                changed_accounts: false,
                            };
                        }
                        if ui.add_enabled(!busy, egui::Button::new(tr("OK"))).clicked() {
                            outcome = self.submit_accept(root);
                        }
                    } else {
                        if ui.add_enabled(!busy, egui::Button::new(tr("OK"))).clicked() {
                            outcome = self.submit_accept(root);
                        }
                        if ui.add_enabled(!busy, egui::Button::new(tr("Cancel"))).clicked() {
                            outcome = SkinDialogOutcome::Close {
                                changed_accounts: false,
                            };
                        }
                    }
                });
            },
        );

        // Render confirmations and notices over the gallery.
        self.render_sub_modal(ui, artwork, root, &mut outcome);
        outcome
    }

    fn render_sub_modal(
        &mut self,
        ui: &mut Ui,
        artwork: &mut Artwork,
        root: &std::path::Path,
        outcome: &mut SkinDialogOutcome,
    ) {
        let Some(mut modal_state) = self.sub_modal.take() else {
            return;
        };
        let parent_enabled = ui.is_enabled();
        let mut keep = true;
        match &mut modal_state {
            SkinSubModal::ConfirmDelete { name, msg_state } => {
                let spec = MessageBoxSpec::warning(
                    "skin_delete_modal",
                    "Confirm Deletion",
                    format!("You are about to delete \"{name}\".\nAre you sure?"),
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no");
                match show_embedded_message_modal_with_enabled(
                    ui.ctx(),
                    artwork,
                    root,
                    &spec,
                    msg_state,
                    parent_enabled,
                ) {
                    MessageBoxResult::Pending => {}
                    MessageBoxResult::Triggered("yes") => {
                        let idx = self.list.index_of(name);
                        match self.list.delete_skin(name, true) {
                            Ok(()) => {
                                self.thumb_textures.remove(name);
                                self.skin_edits.remove(name);
                                self.preview_only = self.account_is_msa;
                                self.selected_key = idx.and_then(|i| {
                                    self.list
                                        .skins
                                        .get(i)
                                        .or_else(|| self.list.skins.last())
                                        .map(|s| s.name())
                                });
                                self.skin_rev = self.skin_rev.wrapping_add(1);
                            }
                            Err(err) => {
                                *outcome = SkinDialogOutcome::Error {
                                    title: "Delete error",
                                    icon: MessageBoxIcon::Warning,
                                    error: err,
                                };
                            }
                        }
                        keep = false;
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                        keep = false;
                    }
                }
            }
            SkinSubModal::Notice {
                id,
                title,
                icon,
                body,
                state,
            } => {
                let spec = MessageBoxSpec::new(id, *title, *icon, body.as_str())
                    .with_buttons([MessageButton::ok()])
                    .with_default("ok");
                if show_embedded_message_modal_with_enabled(
                    ui.ctx(),
                    artwork,
                    root,
                    &spec,
                    state,
                    parent_enabled,
                ) != MessageBoxResult::Pending
                {
                    keep = false;
                }
            }
        }
        if keep {
            self.sub_modal = Some(modal_state);
        }
    }
}

fn draw_skin_cell(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    thumb: Option<&TextureHandle>,
    selected: bool,
    hovered: bool,
    focused: bool,
) {
    let visuals = ui.visuals();
    let background = if selected {
        visuals.selection.bg_fill
    } else if hovered {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    let border = if selected || focused {
        visuals.selection.stroke
    } else if hovered {
        visuals.widgets.hovered.bg_stroke
    } else {
        Stroke::NONE
    };
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect(rect, 3, background, border, StrokeKind::Inside);

    if let Some(tex) = thumb {
        let icon_rect = Rect::from_center_size(
            pos2(rect.center().x, rect.top() + 24.0),
            Vec2::splat(PREVIEW_ICON_SIZE),
        );
        painter.image(
            tex.id(),
            icon_rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    let text_color = if selected {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };
    let mut layout = egui::text::LayoutJob::simple(
        label.to_owned(),
        FontId::proportional(11.5),
        text_color,
        CELL_WIDTH - 8.0,
    );
    layout.halign = Align::Center;
    let galley = ui.fonts(|f| f.layout_job(layout));
    let text_top = (rect.bottom() - galley.size().y - 3.0).max(rect.top() + 45.0);
    let text_pos = pos2(rect.center().x - galley.rect.center().x, text_top);
    painter.galley(text_pos, galley, text_color);
}

fn grid_arrow_target(ui: &mut Ui, current: usize, columns: usize, total: usize) -> Option<usize> {
    if !ui.is_enabled() || total == 0 {
        return None;
    }
    let last = total - 1;
    let candidate = if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
        current.saturating_sub(1)
    } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
        (current + 1).min(last)
    } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
        current.saturating_sub(columns)
    } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
        (current + columns).min(last)
    } else {
        return None;
    };
    (candidate != current).then_some(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn gallery_rename_preserves_shared_offline_skins_after_reopening() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let gallery = root.path().join("skins");
        std::fs::create_dir(&gallery)?;
        let original = gallery.join("Gallery.png");
        let renamed = gallery.join("gallery.png");
        RgbaImage::from_pixel(64, 64, Rgba([40, 50, 60, 255])).save(&original)?;
        let first = auth::add_offline(root.path(), "First")?;
        let second = auth::add_offline(root.path(), "Second")?;
        for account in [&first, &second] {
            auth::set_account_skin(root.path(), &account.uuid, Some(AccountSkin {
                name: "Gallery".into(),
                path: (account.uuid == first.uuid).then(|| original.to_string_lossy().into_owned()),
                model: "CLASSIC".into(),
                ..Default::default()
            }), None)?;
        }
        let saved = auth::accounts(root.path())?;
        let account = saved.iter().find(|account| account.uuid == first.uuid).unwrap();
        let mut state = SkinManageState::open(gallery.clone(), Some(account), false)?;
        state.edit_skin_model("Gallery", SkinArmModel::Slim);
        assert!(state.rename_gallery_skin(root.path(), "Gallery", "gallery")?);
        assert_eq!(state.selected_key.as_deref(), Some("gallery"));
        assert_eq!(state.active_skin_key.as_deref(), Some("gallery"));
        assert_eq!(state.list.get("gallery").unwrap().model, SkinArmModel::Slim);
        let paths = std::fs::read_dir(&gallery)?.collect::<std::io::Result<Vec<_>>>()?;
        assert!(paths.iter().any(|entry| entry.file_name() == "gallery.png"));
        assert!(!paths.iter().any(|entry| entry.file_name() == "Gallery.png"));
        for account in auth::accounts(root.path())? {
            let skin = account.skin.as_ref().unwrap();
            assert_eq!(skin.name, "gallery");
            assert_eq!(skin.path.as_deref(), renamed.to_str());
            let session = auth::session(root.path(), &account.uuid)?;
            assert!(!session.skin.unwrap().slim);
            let reopened = SkinManageState::open(gallery.clone(), Some(&account), false)?;
            assert_eq!(reopened.active_skin_key.as_deref(), Some("gallery"));
        }
        assert!(state.rename_gallery_skin(root.path(), "gallery", "Renamed")?);
        for account in auth::accounts(root.path())? {
            let skin = account.skin.as_ref().unwrap();
            assert_eq!(skin.name, "Renamed");
            assert_eq!(skin.path.as_deref(), gallery.join("Renamed.png").to_str());
        }
        Ok(())
    }

    #[test]
    fn gallery_rescan_keeps_edits_and_refreshes_replaced_texture() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("Gallery.png");
        RgbaImage::from_pixel(64, 64, Rgba([40, 50, 60, 255])).save(&file)?;
        let mut state = SkinManageState::open(dir.path().to_owned(), None, false)?;
        state.edit_skin_model("Gallery", SkinArmModel::Slim);
        state.edit_skin_cape("Gallery", "preview-cape".into());
        let revision = state.skin_rev;

        let replacement = Rgba([70, 80, 90, 255]);
        RgbaImage::from_pixel(64, 64, replacement).save(&file)?;
        state.last_scan -= Duration::from_secs(2);
        state.reconcile_disk(None);

        let skin = state.list.get("Gallery").unwrap();
        assert_eq!(skin.model, SkinArmModel::Slim);
        assert_eq!(skin.cape_id, "preview-cape");
        assert_eq!(*skin.texture.get_pixel(8, 8), replacement);
        assert_ne!(state.skin_rev, revision);
        Ok(())
    }

    #[test]
    fn gallery_import_preserves_existing_preview() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("skins");
        std::fs::create_dir(&dir)?;
        let file = root.path().join("AuditImport.png");
        RgbaImage::from_pixel(64, 64, Rgba([40, 50, 60, 255])).save(dir.join("AuditGreen.png"))?;
        RgbaImage::from_pixel(64, 64, Rgba([10, 20, 90, 255])).save(&file)?;
        let mut state = SkinManageState::open(dir.clone(), None, false)?;
        let imported = state.list.install_skin(&file, None)?;
        state.preview_import_if_empty(imported);
        assert_eq!(state.selected_key.as_deref(), Some("AuditGreen"));
        let bytes = std::fs::read(&file)?;
        assert!(state.on_url_imported(1, Ok((bytes.clone(), "AuditRemote".into(),
            "https://example.test/remote.png".into()))).is_none());
        assert_eq!(state.selected_key.as_deref(), Some("AuditGreen"));
        for name in ["AuditImport", "AuditRemote"] {
            assert_eq!(std::fs::read(&state.list.get(name).unwrap().path)?, bytes);
        }
        Ok(())
    }

    #[test]
    fn msa_gallery_previews_first_skin_without_upload_or_unowned_capes() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut list = SkinList::load(dir.path().to_owned(), None)?;
        let file = dir.path().join("Gallery.png");
        RgbaImage::from_pixel(64, 64, Rgba([40, 50, 60, 255])).save(file)?;
        list.reload(None)?;
        list.get_mut("Gallery").unwrap().cape_id = "local-cape".into();
        list.save()?;
        std::fs::create_dir(list.capes_dir())?;
        RgbaImage::new(64, 32).save(list.capes_dir().join("local-cape.png"))?;

        let account = Account {
            id: "msa-test".into(),
            account_type: auth::AccountType::Msa,
            skin: Some(AccountSkin { cape_id: "owned".into(), ..Default::default() }),
            capes: vec![AccountCape { id: "owned".into(), ..Default::default() }],
            ..Default::default()
        };
        let mut state = SkinManageState::open(dir.path().to_owned(), Some(&account), false)?;
        assert_eq!(state.selected_key.as_deref(), Some("Gallery"));
        assert!(matches!(state.submit_accept(dir.path()), SkinDialogOutcome::Close { changed_accounts: false }));
        assert_eq!(state.capes.len(), 1);
        assert_eq!(state.capes[0].id, "owned");
        state.select_skin("Gallery".into());
        assert!(matches!(
            state.submit_accept(dir.path()),
            SkinDialogOutcome::SyncMsa { png_bytes: Some(_), cape_id: None, .. }
        ));
        Ok(())
    }

    #[test]
    fn msa_uploads_a_replaced_gallery_png_with_the_same_source_url() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = dir.path().join(".msa_cache");
        std::fs::create_dir(&cache)?;
        let cached_skin = cache.join("active.png");
        let original = RgbaImage::from_pixel(64, 64, Rgba([40, 50, 60, 255]));
        original.save(&cached_skin)?;
        let url = "https://textures.minecraft.net/texture/active";
        let account = Account {
            id: "msa-test".into(),
            account_type: auth::AccountType::Msa,
            skin: Some(AccountSkin {
                url: url.into(),
                path: Some(cached_skin.to_string_lossy().into_owned()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let mut list = SkinList::load(dir.path().to_owned(), None)?;
        list.install_skin_bytes(&read_skin_png(&cached_skin)?, "Active", SkinArmModel::Classic, url, "")?;
        let file = dir.path().join("Active.png");
        RgbaImage::from_pixel(64, 64, Rgba([70, 80, 90, 255])).save(file)?;

        let mut state = SkinManageState::open(dir.path().to_owned(), Some(&account), false)?;
        assert_eq!(state.selected_key.as_deref(), Some("Active"));
        assert!(matches!(
            state.submit_accept(dir.path()),
            SkinDialogOutcome::SyncMsa { png_bytes: Some(_), cape_id: None, .. }
        ));
        Ok(())
    }

    #[test]
    fn texture_caches_enforce_lru_caps() -> anyhow::Result<()> {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir()?;
        let mut state = SkinManageState::open(dir.path().to_owned(), None, false)?;
        let img = ColorImage::new([8, 8], egui::Color32::WHITE);

        for i in 0..(MAX_SKIN_THUMB_TEXTURES + 10) {
            let tex = ctx.load_texture(format!("t{i}"), img.clone(), TextureOptions::NEAREST);
            state.thumb_textures.insert(format!("k{i}"), (state.skin_rev, tex));
        }
        assert_eq!(state.thumb_textures.len(), MAX_SKIN_THUMB_TEXTURES);
        assert!(!state.thumb_textures.contains_key("k0"));

        for i in 0..(MAX_SKIN_CAPE_TEXTURES + 5) {
            let tex = ctx.load_texture(format!("c{i}"), img.clone(), TextureOptions::NEAREST);
            state.cape_preview_textures.insert((format!("c{i}"), false), tex);
        }
        assert_eq!(state.cape_preview_textures.len(), MAX_SKIN_CAPE_TEXTURES);
        assert!(!state.cape_preview_textures.contains_key(&("c0".into(), false)));
        Ok(())
    }
}
