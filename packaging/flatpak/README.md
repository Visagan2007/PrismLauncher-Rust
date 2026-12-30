# Flatpak

The bundle uses the existing Prism Launcher (Rust) application ID and Freedesktop 25.08. Java runtimes can be downloaded from the launcher into its Flatpak data directory.

On Linux, install Flatpak Builder, Cargo, and Python 3.11 or later. Install the matching runtime and build tools for your architecture.

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user flathub org.freedesktop.Platform//25.08 org.freedesktop.Sdk//25.08 org.freedesktop.Sdk.Extension.rust-stable//25.08
sh scripts/package-flatpak.sh dist
flatpak install --user --bundle dist/PrismLauncher-Rust-VERSION-ARCH.flatpak
flatpak run io.github.visagan2007.prismlauncherrust
```

Replace `VERSION` and `ARCH` with the values in the generated filename. The script stages the checked-out sources and uses Cargo.lock to fetch and verify dependencies before starting the offline build. The launcher stores its data under `~/.var/app/io.github.visagan2007.prismlauncherrust/data/PrismRust`.

The **Build Flatpak** workflow can build and smoke-test the bundles on x86-64 and ARM64. It provides downloadable workflow artifacts. [Flatpak build guide](https://docs.flatpak.org/en/latest/building-introduction.html)

# BSD build verification

The **Verify FreeBSD build** workflow is a compile and CLI smoke test on FreeBSD 14.4 x86-64. Native Minecraft launch on BSD still requires a launcher integration for platform-specific Java and LWJGL paths. The upstream FreeBSD port supplies those paths with downstream patches. [Upstream FreeBSD port](https://cgit.freebsd.org/ports/tree/games/prismlauncher)
