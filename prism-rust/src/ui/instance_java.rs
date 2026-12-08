use super::{Context, Event, LaunchSettings, Launcher, thread};
use crate::instances::LaunchOverrides;

impl LaunchSettings {
    pub(super) fn apply_java_overrides(&mut self, overrides: &LaunchOverrides) {
        if let Some(java) = overrides
            .java
            .as_deref()
            .filter(|java| !java.trim().is_empty())
        {
            self.java = java.trim().to_owned();
            self.instance_java_override = true;
        }
        if let Some(args) = &overrides.jvm_args {
            self.jvm_args.clone_from(args);
        }
        if let Some(ignore) = overrides.ignore_java_compatibility {
            self.ignore_java_compatibility = ignore;
        }
        self.max_mb = overrides.max_mb.unwrap_or(self.max_mb).max(128);
        self.min_mb = overrides
            .min_mb
            .unwrap_or(self.min_mb)
            .clamp(128, self.max_mb);
    }
}

impl Launcher {
    pub(super) fn start_java_test(&mut self, ctx: &Context, settings: LaunchSettings) -> u64 {
        let id = self.next_request_id();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = std::panic::catch_unwind(|| {
                crate::java_detector::test_java_settings(
                    &settings.java,
                    Some(settings.min_mb),
                    Some(settings.max_mb),
                    &settings.jvm_args,
                )
            });
            let (ok, message) = match result {
                Ok(Ok(message)) => (true, message),
                Ok(Err(error)) => (false, format!("{error:#}")),
                Err(_) => (false, "The Java test stopped unexpectedly.".into()),
            };
            let _ = tx.send(Event::JavaTestFinished(id, ok, message));
            ctx.request_repaint();
        });
        id
    }
}

#[cfg(test)]
mod tests {
    use crate::instances::InstanceJavaSettings;
    use crate::ui::Preferences;

    #[test]
    fn draft_test_uses_the_same_overrides_as_launch() {
        let defaults = Preferences {
            java: "global-java".into(),
            jvm_args: "-Dglobal=true".into(),
            min_mb: Some(256),
            max_mb: Some(1024),
            ..Default::default()
        };
        let mut draft = InstanceJavaSettings {
            override_location: true,
            java_path: Some("local Java".into()),
            ignore_compatibility: Some(true),
            override_args: true,
            jvm_args: Some(String::new()),
            max_mb: Some(768),
            ..Default::default()
        };
        let mut settings = defaults.launch_settings();
        settings.java_search_root = Some("managed Java".into());
        settings.apply_java_overrides(&draft.launch_overrides());
        assert_eq!(settings.java, "local Java");
        assert!(settings.instance_java_override);
        assert!(settings.java_search_root.is_some());
        assert!(settings.ignore_java_compatibility);
        assert_eq!(settings.jvm_args, "");
        assert_eq!((settings.min_mb, settings.max_mb), (256, 1024));

        draft.override_memory = true;
        settings = defaults.launch_settings();
        settings.apply_java_overrides(&draft.launch_overrides());
        assert_eq!((settings.min_mb, settings.max_mb), (256, 768));
    }
}
