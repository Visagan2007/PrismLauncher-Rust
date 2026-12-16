use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Gpu {
    default: bool,
    discrete: Option<bool>,
    environment: Vec<String>,
}

fn discrete_variables(gpus: impl IntoIterator<Item = Gpu>) -> Vec<(String, String)> {
    gpus.into_iter()
        .find(|gpu| gpu.discrete.unwrap_or(!gpu.default))
        .map_or_else(Vec::new, |gpu| {
            gpu.environment
                .chunks_exact(2)
                .filter_map(|pair| {
                    let (key, value) = (&pair[0], &pair[1]);
                    (!key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0'))
                        .then(|| (key.clone(), value.clone()))
                })
                .collect()
        })
}

#[cfg(target_os = "linux")]
fn switcheroo_variables() -> zbus::Result<Vec<(String, String)>> {
    use std::collections::HashMap;
    use zbus::blocking::{Proxy, connection::Builder};
    use zbus::zvariant::OwnedValue;

    const SERVICE: &str = "net.hadess.SwitcherooControl";
    let connection = Builder::system()?
        .method_timeout(std::time::Duration::from_secs(2))
        .build()?;
    let proxy = Proxy::new(
        &connection,
        SERVICE,
        "/net/hadess/SwitcherooControl",
        SERVICE,
    )?;
    let gpus: Vec<HashMap<String, OwnedValue>> = proxy.get_property("GPUs")?;
    Ok(discrete_variables(gpus.into_iter().map(|mut fields| {
        Gpu {
            default: fields
                .get("Default")
                .and_then(|value| bool::try_from(value).ok())
                .unwrap_or(false),
            discrete: fields
                .get("Discrete")
                .and_then(|value| bool::try_from(value).ok()),
            environment: fields
                .remove("Environment")
                .and_then(|value| Vec::<String>::try_from(value).ok())
                .unwrap_or_default(),
        }
    })))
}

enum GpuOffload {
    Disabled,
    Switcheroo(Vec<(String, String)>),
    DriverDefaults,
}

fn apply_game_variables(env: &mut BTreeMap<String, String>, gpu: GpuOffload, zink: bool) {
    match gpu {
        GpuOffload::Disabled => {}
        GpuOffload::Switcheroo(variables) => env.extend(variables),
        GpuOffload::DriverDefaults => env.extend([
            ("DRI_PRIME".into(), "1".into()),
            ("__NV_PRIME_RENDER_OFFLOAD".into(), "1".into()),
            ("__VK_LAYER_NV_optimus".into(), "NVIDIA_only".into()),
            ("__GLX_VENDOR_LIBRARY_NAME".into(), "nvidia".into()),
        ]),
    }
    if zink {
        env.extend([
            ("__GLX_VENDOR_LIBRARY_NAME".into(), "mesa".into()),
            ("MESA_LOADER_DRIVER_OVERRIDE".into(), "zink".into()),
            ("GALLIUM_DRIVER".into(), "zink".into()),
            ("LIBGL_KOPPER_DRI2".into(), "1".into()),
        ]);
    }
}

#[cfg(target_os = "linux")]
pub(super) fn apply(settings: &super::LaunchSettings, env: &mut BTreeMap<String, String>) {
    if settings.enable_mangohud
        && let Some(path) = find_mangohud()
    {
        let clean = super::custom_commands::clean_environment(std::env::vars_os());
        let inherited = clean
            .get(std::ffi::OsStr::new("LD_PRELOAD"))
            .map(|value| value.to_string_lossy())
            .unwrap_or_default();
        let current = env
            .get("LD_PRELOAD")
            .map_or(inherited.as_ref(), String::as_str);
        let preload = mangohud_preload(current, &path);
        env.insert("LD_PRELOAD".into(), preload);
        env.insert("MANGOHUD".into(), "1".into());
    }
    let gpu = if settings.use_discrete_gpu {
        switcheroo_variables()
            .map(GpuOffload::Switcheroo)
            .unwrap_or(GpuOffload::DriverDefaults)
    } else {
        GpuOffload::Disabled
    };
    apply_game_variables(env, gpu, settings.use_zink);
}

fn mangohud_preload(existing: &str, library: &Path) -> String {
    let mut entries: Vec<String> = existing
        .split(':')
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect();
    if let Some(dir) = library.parent() {
        for name in [
            "libMangoHud_dlsym.so",
            "libMangoHud_opengl.so",
            "libMangoHud_shim.so",
        ] {
            let sibling = dir.join(name);
            if sibling.is_file() {
                let element = sibling.to_string_lossy().into_owned();
                if !entries.contains(&element) {
                    entries.push(element);
                }
            }
        }
    }
    let primary = library.to_string_lossy().into_owned();
    if !entries.contains(&primary) {
        entries.push(primary);
    }
    entries.join(":")
}

fn candidate_manifest_library(
    layer_dirs: impl IntoIterator<Item = PathBuf>,
    architecture: &str,
    resolve_soname: impl Fn(&Path) -> Option<PathBuf>,
) -> Option<PathBuf> {
    for dir in layer_dirs {
        for manifest in [
            format!("MangoHud.{architecture}.json"),
            "MangoHud.json".to_owned(),
        ] {
            let path = dir.join(manifest);
            if !fs::metadata(&path)
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 1024 * 1024)
            {
                continue;
            }
            let Ok(bytes) = fs::read(path) else { continue };
            let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            let Some(name) = doc["layer"]["library_path"]
                .as_str()
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            let name = Path::new(name);
            let path = if name.is_absolute() {
                name.is_file().then(|| name.to_owned())
            } else if name.components().count() > 1 {
                fs::canonicalize(dir.join(name))
                    .ok()
                    .filter(|path| path.is_file())
            } else {
                resolve_soname(name)
            };
            if path.is_some() {
                return path;
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn find_mangohud() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let split = |key: &str, fallback: &str| {
        let value = std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| OsString::from(fallback));
        std::env::split_paths(&value)
            .filter(|path| !path.as_os_str().is_empty())
            .collect::<Vec<_>>()
    };
    let path_from_home = |key: &str, suffix: &str| {
        std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(suffix)))
    };
    let vulkan = |path: PathBuf| path.join("vulkan/implicit_layer.d");
    let dirs = split("VK_LAYER_PATH", "")
        .into_iter()
        .chain(
            split("XDG_DATA_DIRS", "/usr/local/share:/usr/share")
                .into_iter()
                .map(vulkan),
        )
        .chain(path_from_home("XDG_DATA_HOME", ".local/share").map(vulkan))
        .chain([PathBuf::from("/etc")])
        .chain(split("XDG_CONFIG_DIRS", "/etc/xdg").into_iter().map(vulkan))
        .chain(path_from_home("XDG_CONFIG_HOME", ".config").map(vulkan));
    candidate_manifest_library(dirs, std::env::consts::ARCH, find_shared_library)
}

#[cfg(target_os = "linux")]
pub(super) fn system_native_library(label: &str) -> Option<PathBuf> {
    let names = match label {
        "GLFW" => ["libglfw.so", "libglfw.so.3"],
        "OpenAL" => ["libopenal.so", "libopenal.so.1"],
        "SDL" => ["libSDL3.so", "libSDL3.so.0"],
        _ => return None,
    };
    names
        .into_iter()
        .find_map(|name| find_shared_library(Path::new(name)))
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn find_shared_library(name: &Path) -> Option<PathBuf> {
    use libloading::os::unix::Library;
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;

    // dlopen uses the host loader's search order. The handle is held until glibc
    // has returned the search directory through the PATH_MAX origin buffer.
    unsafe {
        let library = Library::open(Some(name), libc::RTLD_NOW | libc::RTLD_LOCAL).ok()?;
        let raw = library.into_raw();
        let mut origin = [0 as libc::c_char; libc::PATH_MAX as usize];
        let result = libc::dlinfo(raw, libc::RTLD_DI_ORIGIN, origin.as_mut_ptr().cast());
        let _library = Library::from_raw(raw);
        if result != 0 {
            return None;
        }
        let directory = CStr::from_ptr(origin.as_ptr());
        let path = Path::new(std::ffi::OsStr::from_bytes(directory.to_bytes())).join(name);
        path.is_file().then_some(path)
    }
}

#[cfg(all(target_os = "linux", not(target_env = "gnu")))]
fn find_shared_library(name: &Path) -> Option<PathBuf> {
    let paths = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    std::env::split_paths(&paths)
        .chain(
            ["/usr/local/lib", "/lib", "/usr/lib"]
                .into_iter()
                .map(PathBuf::from),
        )
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

#[cfg(target_os = "linux")]
pub(super) struct GameModeSession {
    library: libloading::Library,
    pid: libc::pid_t,
}

#[cfg(target_os = "linux")]
impl GameModeSession {
    pub(super) fn request(pid: u32) -> Option<Self> {
        let pid = libc::pid_t::try_from(pid).ok()?;
        // These are the documented entry points in the system GameMode client.
        let library = unsafe { libloading::Library::new("libgamemode.so.0") }.ok()?;
        unsafe {
            let check = library
                .get::<unsafe extern "C" fn() -> libc::c_int>(b"gamemode_query_status\0")
                .ok()?;
            let start = library
                .get::<unsafe extern "C" fn(libc::pid_t) -> libc::c_int>(
                    b"gamemode_request_start_for\0",
                )
                .ok()?;
            if check() < 0 || start(pid) < 0 {
                return None;
            }
        }
        Some(Self { library, pid })
    }
}

#[cfg(target_os = "linux")]
impl Drop for GameModeSession {
    fn drop(&mut self) {
        unsafe {
            if let Ok(end) = self
                .library
                .get::<unsafe extern "C" fn(libc::pid_t) -> libc::c_int>(
                    b"gamemode_request_end_for\0",
                )
            {
                end(self.pid);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_the_first_discrete_gpu_and_keeps_zink_precedence() {
        let switcheroo = discrete_variables([
            Gpu {
                default: true,
                environment: vec!["DRI_PRIME".into(), "0".into()],
                ..Default::default()
            },
            Gpu {
                default: false,
                discrete: Some(false),
                ..Default::default()
            },
            Gpu {
                discrete: Some(true),
                environment: vec![
                    "DRI_PRIME".into(),
                    "pci-0000_03_00_0".into(),
                    "__GLX_VENDOR_LIBRARY_NAME".into(),
                    "nvidia".into(),
                    "orphan".into(),
                ],
                ..Default::default()
            },
        ]);
        let mut environment = BTreeMap::from([
            ("DRI_PRIME".into(), "custom".into()),
            ("FIXTURE".into(), "both".into()),
        ]);
        apply_game_variables(&mut environment, GpuOffload::Switcheroo(switcheroo), true);
        assert_eq!(environment["DRI_PRIME"], "pci-0000_03_00_0");
        assert_eq!(environment["__GLX_VENDOR_LIBRARY_NAME"], "mesa");
        assert_eq!(environment["MESA_LOADER_DRIVER_OVERRIDE"], "zink");
        assert_eq!(environment["FIXTURE"], "both");
        assert!(!environment.contains_key("__VK_LAYER_NV_optimus"));

        let mut environment = BTreeMap::new();
        apply_game_variables(&mut environment, GpuOffload::DriverDefaults, false);
        assert_eq!(environment["DRI_PRIME"], "1");
        assert_eq!(environment["__VK_LAYER_NV_optimus"], "NVIDIA_only");
        let other = environment.clone();
        apply_game_variables(&mut environment, GpuOffload::Disabled, false);
        assert_eq!(environment, other);
    }

    #[test]
    fn mangohud_manifest_resolves_real_libraries_and_composes_preloads() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let layers = directory.path().join("layers");
        let lib_dir = directory.path().join("lib");
        fs::create_dir(&layers)?;
        fs::create_dir(&lib_dir)?;
        let library = lib_dir.join("libMangoHud.so");
        let shim = lib_dir.join("libMangoHud_shim.so");
        fs::write(&library, "primary")?;
        fs::write(&shim, "shim")?;
        fs::write(
            layers.join("MangoHud.x86_64.json"),
            br#"{"layer":{"library_path":"missing-library.so"}}"#,
        )?;
        fs::write(
            layers.join("MangoHud.json"),
            br#"{"layer":{"library_path":"../lib/libMangoHud.so"}}"#,
        )?;
        let resolved = candidate_manifest_library([layers], "x86_64", |_| None).unwrap();
        assert_eq!(resolved, fs::canonicalize(&library)?);
        let shim = fs::canonicalize(shim)?;
        let before = "existing.so";
        let after = mangohud_preload(before, &resolved);
        assert_eq!(
            after,
            format!("{before}:{}:{}", shim.display(), resolved.display())
        );
        #[cfg(unix)]
        assert_eq!(mangohud_preload(&after, &resolved), after);
        Ok(())
    }
}
