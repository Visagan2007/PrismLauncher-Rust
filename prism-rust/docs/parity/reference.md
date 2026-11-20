# Upstream parity reference

## Source identity

`PrismLauncher/` is an ignored source export, with no `.git` entry or submodule worktrees. `git -C PrismLauncher rev-parse --show-toplevel` resolves to the surrounding Rust repository. The reference declares **12.0.0** in `CMakeLists.txt`. The file set and contents match [upstream commit `15125f168cb414384e540d6f6370f4868579145a`](https://github.com/PrismLauncher/PrismLauncher/commit/15125f168cb414384e540d6f6370f4868579145a) after accounting for Windows checkout line endings.

| Observation | Result |
| --- | --- |
| Files in supplied export and commit archive | 1,758 in each, with identical relative paths |
| Byte differences | 1,473 files, each matching after CRLF-to-LF conversion |
| Local byte-exact source digest | `739862c80d8e2d6c9d70d85142c3dbc86a5bf023d6fd5647fe6e2539b3001940` |
| Symlinks in the commit archive | `libraries/launcher/LICENSE` and `tests/testdata/PackageManifest/inspect/a/b/b.txt`. Both are stored as regular files containing the link target in the Windows export. |
| Submodules recovered into a separate temporary checkout | `libraries/libnbtplusplus` at `3538933614059f0f44388a2b16f3db25ce42285b` and `cmake/vcpkg` at `908da3a305a0a8028d9602ab241b433652b3df69` |

The older [REA reference summary](../../rea-reference.json) lists the same Git HEAD with unknown dirty state. It reports 1,750 files and two symlinks, with seven exclusions covering Git metadata, two fixture `tags` directories and four XML or text log fixtures. These files are included in the checkout comparison. The summary has zero relationship records and establishes historical inventory only.

To reproduce the source match from the repository root, download the commit ZIP and compare each local file against the corresponding entry. This also recomputes the byte-exact digest over sorted UTF-8 lines of `kind<TAB>relative-path<TAB>sha256<LF>`.

```powershell
$revision = '15125f168cb414384e540d6f6370f4868579145a'
$env:PRISM_PARITY_SOURCE_ARCHIVE = Join-Path ([IO.Path]::GetTempPath()) 'prism-upstream-source.zip'
curl.exe -fL -o $env:PRISM_PARITY_SOURCE_ARCHIVE "https://codeload.github.com/PrismLauncher/PrismLauncher/zip/$revision"
@'
import hashlib
import os
from pathlib import Path
from zipfile import ZipFile

root = Path("PrismLauncher")
files = {path.relative_to(root).as_posix(): path
         for path in root.rglob("*") if path.is_file() or path.is_symlink()}
fingerprint = hashlib.sha256()
local = {}
for name, path in sorted(files.items()):
    is_link = path.is_symlink()
    kind = "symlink" if is_link else "file"
    data = os.readlink(path).encode("utf-8") if is_link else path.read_bytes()
    local[name] = data
    fingerprint.update(f"{kind}\t{name}\t{hashlib.sha256(data).hexdigest()}\n".encode("utf-8"))

with ZipFile(os.environ["PRISM_PARITY_SOURCE_ARCHIVE"]) as archive:
    expected = {member.filename.split("/", 1)[1]: archive.read(member)
                for member in archive.infolist() if not member.is_dir()}

assert local.keys() == expected.keys()
changed = [name for name in local if local[name] != expected[name]]
assert all(local[name].replace(b"\r\n", b"\n") == expected[name] for name in changed)
print(len(local), len(changed), fingerprint.hexdigest())
'@ | python -
```

## Exact Windows artifact

[Upstream Build run 43883479721](https://github.com/PrismLauncher/PrismLauncher/actions/runs/43883479721) built the pinned merge-queue revision. Its [portable artifact 14234042411](https://github.com/PrismLauncher/PrismLauncher/actions/runs/43883479721/artifacts/14234042411) is the selected reference. The GitHub connector supplied the ZIP when the anonymous artifact download returned HTTP 401. Its computed SHA-256 matches the [GitHub artifact metadata](https://api.github.com/repos/PrismLauncher/PrismLauncher/actions/artifacts/14234042411).

| Property | Observed value |
| --- | --- |
| Artifact | `PrismLauncher-Windows-MSVC-Portable-15125f1-Debug`, 86,620,942 bytes |
| Artifact SHA-256 | `87e55443dd12ce5ac290eaac0177b3bfb6c3f4cd151bbac52b82b23b46320cd6` |
| Launcher SHA-256 | `ff468ebf7875a7b4dfff255d78d3a6d4b0eab2ac588195ea159d4d7778d0e300` |
| PE identity | x64 machine type `0x8664`, launcher file version `12.0.0.0` |
| Qt version | `Qt6Core.dll` file version `6.11.2.0`, SHA-256 `22c113a5644b875b2c85482723cd5d2e6a3a4029169778fcc78adde08ef3b6aa` |
| Default Qt widget style | `windows11`, observed in the launcher's startup log with an empty `--dir` profile |
| CI configuration | Windows Server 2022 runner, MSVC amd64, `x64-windows` vcpkg triplet, `Debug`, CMake preset `ci`, `Launcher_BUILD_PLATFORM=official`, `Launcher_BUILD_ARTIFACT=Windows-MSVC-Qt6`, Java downloader and LTO ON, warning-as-error ON |
| Local probe host | Windows 11 Home Single Language, build 26200, x64 |
| Installed copy on probe host | 11.1.1, Qt 6.10.2. The parity probes use the extracted 12.0.0 artifact. |

The ZIP is cached locally under `C:/Users/Public/Documents/prism-parity-15125f1/upstream-win-x64-portable.zip`. The extraction used for tests is `$env:TEMP/prism-parity-15125f168cb414384e540d6f6370f4868579145a/upstream-win-x64-portable`. Use a separate empty directory for `--dir` and a separately seeded root for the Rust run.

Use [the build instructions](https://prismlauncher.org/wiki/development/build-instructions/) and the pinned `.github/workflows/build.yml`, `.github/actions/setup-dependencies/action.yml` and `CMakePresets.json` for a clean rebuild. The pinned top-level CMake file requires CMake 3.25, C++23 and Qt 6.8 or later. The CI preset requires CMake 3.28 and uses Ninja Multi-Config. Dependencies include ECM, Qt NetworkAuth, cmark, libqrencode, libarchive, toml++ and zlib. A Java compiler that supports `-source 7 -target 7` is needed for the Java helpers. The probe host has MSVC and the CMake/Ninja copies bundled with Visual Studio Build Tools. A matching Qt development SDK and a compatible Java compiler were absent from the inspected local toolchain. The signed-in artifact download provided the exact executable, so no local upstream build was run.

## Source gates

| Feature | Upstream source and condition |
| --- | --- |
| Java downloader | `CMakeLists.txt` sets `Launcher_ENABLE_JAVA_DOWNLOADER` ON by default on Windows and macOS, OFF by default on other Unix. The preset explicitly enables it. `buildconfig/BuildConfig.cpp.in` maps this to `JAVA_DOWNLOADER_ENABLED`. |
| CurseForge and Microsoft | `Application::updateCapabilities` sets `SupportsFlame` and `SupportsMSA` from the configured API key and client ID, including settings overrides. `NewInstanceDialog` adds the Flame page only for `SupportsFlame`. |
| Application updates | The non-Apple CMake build emits the updater target when the GitHub repository and artifact name are set. `Application::updaterEnabled` also checks for the shipped updater executable on the platforms that use it. macOS uses the configured Sparkle public key and appcast. |
| Linux GameMode and D-Bus | `CMakeLists.txt` checks pkg-config for GameMode on Linux. `launcher/CMakeLists.txt` defines `ENABLE_GAMEMODE` when enabled and `WITH_QTDBUS` when target support is present. |
| Portable layout and native packaging | `CMakeLists.txt`, `program_info/` and the platform packaging workflow place the portable marker, Windows setup and file-link resources, macOS bundle resources, or Linux desktop and MIME metadata in the applicable packages. |
| Style | `ThemeManager::ThemeManager` records `QApplication::style()->objectName()` as the default widget style. The selected package ships `qwindows.dll` and `qmodernwindowsstyle.dll`. |

## Observations and limits

- REA `open_binary` bound the verified ZIP. `inspect_artifact` retained complete central-directory inventory of 35 file members plus the root container under `ev_711ef383e33d1c56f63c9e01080abb1b7c3cac42092c5e91d82e8ea4f825d875`. The focused occurrence view `ev_7912401a381dc0dfd4dace6f6f3d0a71745e860d76c8a51d601b5348e66f71c7` covers the launcher, updater, file-link helper, Qt Core, Windows platform and style plugins, launch JAR, portable marker and manifest. The export is `C:/Users/Public/Documents/prism-parity-15125f1/upstream-win-x64-portable-rea.json`. The REA binary session is closed. This inventory covers package members.
- Controlled Windows subprocess runs invoked the extracted launcher as `prismlauncher.exe --dir $DISPOSABLE <args>`, with captured stdout/stderr, a ten-second timeout and no files produced in the disposable directory. The installed 11.1.1 copy and its data were left untouched.
- A separate launch with a fresh `--dir` logged `System theme seems to be: "windows11"`. The probe stopped the owned process after recording that line.

| Arguments | Exit code | Observed output |
| --- | --- | --- |
| `--version` | 0 | Stdout first line `PrismLauncher 12.0.0-gh-readonly-queue/develop/pr-6355-c86c799a8729ca4e4ea3416560ef2f7fe1f3a761`. Second line is the full pinned commit SHA. |
| `--help` | 0 | Stdout lists the usage `[options] [URL...]` and `--dir`, `--launch`, `--server`, `--world`, `--profile`, `--offline`, `--alive`, `--show-window`, `--import`, `--show`, `--help`, `--help-all` and `--version`. |
| `--world ParityWorld` | 1 | Stderr `--server, --profile and --offline can only be used in combination with --launch!` |
| `--unsupported-prism-parity-test` | 1 | Stderr `PrismLauncher: Unknown option 'unsupported-prism-parity-test'.` |

REA process capture requires Linux or macOS. REA native UI observation requires macOS 14 or later. Windows paired visual and interaction comparisons need a Windows desktop capture with the tested style, theme, scaling, locale and disposable fixture recorded. Provider and account behavior, packaging on other platforms and Rust equivalence are outside the observations recorded above.
