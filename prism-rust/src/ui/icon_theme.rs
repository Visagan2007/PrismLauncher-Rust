#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum IconTheme {
    #[default]
    Colored,
    Flat,
    FlatWhite,
}

impl IconTheme {
    pub(super) fn from_setting(value: &str) -> Self {
        match value.trim() {
            "Flat" | "flat" | "Material (Black)" => Self::Flat,
            "Flat White" | "flat_white" | "Material (White)" => Self::FlatWhite,
            _ => Self::Colored,
        }
    }

    pub(super) fn glyphs(self) -> impl Iterator<Item = (&'static str, &'static [u8])> {
        GLYPHS
            .iter()
            .filter_map(move |&(key, flat, white)| match self {
                Self::Colored => None,
                Self::Flat => Some((key, flat)),
                Self::FlatWhite => Some((key, white)),
            })
    }
}

type ThemeGlyph = (&'static str, &'static [u8], &'static [u8]);

macro_rules! theme_glyphs {
    ($($key:literal),+ $(,)?) => {
        &[$((
            $key,
            include_bytes!(concat!("../../assets/icon-themes/flat/", $key, ".svg")),
            include_bytes!(concat!("../../assets/icon-themes/flat_white/", $key, ".svg")),
        )),+]
    };
}

const GLYPHS: &[ThemeGlyph] = theme_glyphs![
    "about",
    "accounts",
    "appearance",
    "bug",
    "centralmods",
    "checkupdate",
    "copy",
    "datapacks",
    "delete",
    "discord",
    "externaltools",
    "export",
    "help",
    "instance-settings",
    "java",
    "language",
    "launch",
    "loadermods",
    "log",
    "new",
    "news",
    "notes",
    "proxy",
    "reddit-alien",
    "refresh",
    "rename",
    "resourcepacks",
    "screenshots",
    "server",
    "settings",
    "shaderpacks",
    "shortcut",
    "star",
    "status-bad",
    "status-good",
    "status-running",
    "status-yellow",
    "tag",
    "viewfolder",
    "worlds",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Artwork, Context, Launcher, Preferences, Store};

    #[test]
    fn flat_themes_render_their_glyphs_and_preserve_other_artwork() {
        let ctx = Context::default();
        let mut artwork = Artwork::new(&ctx);
        let preserved = [
            "grass",
            "minecraft",
            "modrinth",
            "flame",
            "noaccount",
            "cat",
        ]
        .map(|key| (key, artwork.glyphs[key].id()));
        let base_new = artwork.glyphs["new"].id();
        let base_cat = artwork.glyphs["cat"].id();
        let mut previous_new = base_new;

        for (name, theme) in [
            ("Flat", IconTheme::Flat),
            ("Flat White", IconTheme::FlatWhite),
        ] {
            artwork.set_icon_theme(&ctx, name);
            assert_eq!(artwork.icon_theme, theme);
            for (key, _) in theme.glyphs() {
                assert_ne!(
                    artwork.glyphs[key].id(),
                    artwork.base_glyphs[key].id(),
                    "{name} {key}"
                );
            }
            assert_ne!(artwork.glyphs["new"].id(), previous_new);
            previous_new = artwork.glyphs["new"].id();
            assert_eq!(artwork.base_glyphs["cat"].id(), base_cat);
            for (key, previous) in preserved {
                assert_eq!(artwork.glyphs[key].id(), previous, "{name} {key}");
            }
        }

        artwork.set_icon_theme(&ctx, "Simple (Colored)");
        assert_eq!(artwork.glyphs["new"].id(), base_new);
        assert_eq!(artwork.glyphs["cat"].id(), base_cat);
    }

    #[test]
    fn fresh_profiles_use_flat_white_and_cancel_restores_saved_icons() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
        assert_eq!(launcher.preferences.icon_theme, "Flat White");
        assert_eq!(launcher.artwork.icon_theme, IconTheme::FlatWhite);

        let root = tempfile::tempdir()?;
        Preferences {
            icon_theme: "Simple (Colored)".into(),
            ..Preferences::default()
        }
        .write(root.path())?;
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
        assert_eq!(launcher.artwork.icon_theme, IconTheme::Colored);
        launcher.settings_backup = Some(launcher.preferences.clone());
        launcher.preferences.icon_theme = "Flat".into();
        launcher.apply_theme(&ctx);
        assert_eq!(launcher.artwork.icon_theme, IconTheme::Flat);

        launcher.restore_settings_backup(&ctx);
        assert_eq!(launcher.preferences.icon_theme, "Simple (Colored)");
        assert_eq!(launcher.artwork.icon_theme, IconTheme::Colored);
        assert_eq!(
            Preferences::read(root.path())?.icon_theme,
            "Simple (Colored)"
        );
        Ok(())
    }
}
