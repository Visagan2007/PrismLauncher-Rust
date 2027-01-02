// Contributor names and links from Prism Launcher's launcher/resources/documents/credits.html.
// Kept locally so builds do not require a separate upstream source checkout.
use super::{Ui, tr};
use crate::build_config::PROJECT_REPOSITORY;

pub(super) fn render(ui: &mut Ui) {
    ui.vertical_centered(|ui| {
        ui.strong(tr("Prism Launcher Developers"));
        for (name, label, url) in [
            (
                "Sefa Eyeoglu (Scrumplex)",
                "Website",
                "https://scrumplex.net",
            ),
            ("d-513", "GitHub", "https://github.com/d-513"),
            ("txtsd", "Website", "https://ihavea.quest"),
            ("timoreo", "GitHub", "https://github.com/timoreo22"),
            ("ZekeZ", "GitHub", "https://github.com/ZekeZDev"),
            (
                "cozyGalvinism",
                "GitHub",
                "https://github.com/cozyGalvinism",
            ),
            ("DioEgizio", "GitHub", "https://github.com/DioEgizio"),
            ("flowln", "GitHub", "https://github.com/flowln"),
            ("ViRb3", "GitHub", "https://github.com/ViRb3"),
            ("Rachel Powers (Ryex)", "GitHub", "https://github.com/Ryex"),
            ("TayouVR", "GitHub", "https://github.com/TayouVR"),
            ("TheKodeToad", "GitHub", "https://github.com/TheKodeToad"),
            ("getchoo", "GitHub", "https://github.com/getchoo"),
            (
                "Alexandru Tripon (Trial97)",
                "GitHub",
                "https://github.com/Trial97",
            ),
        ] {
            contributor(ui, name, label, url);
        }
        ui.add_space(6.0);
        ui.strong(tr("MultiMC Developers"));
        for (name, label, url) in [
            ("Andrew Okin", "forkk@forkk.net", "mailto:forkk@forkk.net"),
            (
                "Petr Mrázek",
                "peterix@gmail.com",
                "mailto:peterix@gmail.com",
            ),
            (
                "Sky Welch",
                "multimc@bunnies.io",
                "mailto:multimc@bunnies.io",
            ),
            (
                "Jan (02JanDal)",
                "02jandal@gmail.com",
                "mailto:02jandal@gmail.com",
            ),
            ("RoboSky", "@RoboSky_", "https://twitter.com/RoboSky_"),
        ] {
            contributor(ui, name, label, url);
        }
        ui.add_space(6.0);
        ui.strong(tr("With special thanks to"));
        for (name, label, url) in [
            ("Boba", "Website", "https://bobaonline.neocities.org/"),
            ("AutiOne", "Website", "https://auti.one/"),
            ("Fulmine", "Website", "https://fulmine.xyz/"),
            ("ely", "GitHub", "https://github.com/elyrodso"),
            ("gon sawa", "GitHub", "https://github.com/gonsawa"),
            ("Pankakes", "", ""),
            ("tobimori", "GitHub", "https://github.com/tobimori"),
            (
                "Orochimarufan",
                "orochimarufan.x3@gmail.com",
                "mailto:orochimarufan.x3@gmail.com",
            ),
            ("TakSuyu", "taksuyu@gmail.com", "mailto:taksuyu@gmail.com"),
            ("Kilobyte", "stiepen22@gmx.de", "mailto:stiepen22@gmx.de"),
            (
                "Rootbear75",
                "@rootbear75",
                "https://twitter.com/rootbear75",
            ),
            (
                "Zeker Zhayard",
                "@Zeker_Zhayard",
                "https://twitter.com/zeker_zhayard",
            ),
        ] {
            contributor(ui, name, label, url);
        }
        ui.add_space(6.0);
        ui.label(tr("Everyone who helped establish our branding!"));
        ui.hyperlink_to(
            tr("And everyone else who contributed!"),
            "https://github.com/PrismLauncher/PrismLauncher/graphs/contributors",
        );
        ui.add_space(6.0);
        ui.strong(tr("Prism Rust"));
        ui.hyperlink_to(
            tr("Prism Launcher (Rust) contributors"),
            format!("{PROJECT_REPOSITORY}/graphs/contributors"),
        );
        ui.label(tr(
            "Includes work by Prism Launcher, PolyMC and MultiMC contributors.",
        ));
        ui.label(tr("Interface powered by egui, eframe and Glow."));
    });
}

fn contributor(ui: &mut Ui, name: &str, label: &str, url: &str) {
    if url.is_empty() {
        ui.label(name);
    } else {
        ui.hyperlink_to(format!("{name} <{label}>"), url);
    }
}
