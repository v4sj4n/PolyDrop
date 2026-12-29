<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
    <img src="docs/logo-light.svg" width="420" alt="PolyDrop">
  </picture>
</h1>

A Linux desktop app that exchanges files with nearby Android phones through Quick Share. Nothing needs to be installed on the phone. There is a native app for **GNOME** and one for **KDE Plasma**, and a third that runs on any other desktop. Experimental AirDrop works on Apple Silicon Macs with Broadcom Wi-Fi running Aurora Linux.

**Status: early development.** Sending has been tested with a Galaxy S25 Ultra: 512 MiB took 8 seconds over Quick Share at best, and 23 seconds over AirDrop, from accepting on the phone. See the [measurements](bench/RESULTS.md#fastest-transfers-to-a-galaxy-s25-ultra), the [design](docs/designs/project-polydrop.md) and the [plan](docs/starting-plan.md).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/gnome-devices-dark.png">
    <img src="docs/screenshots/gnome-devices-light.png" width="32%" alt="The GNOME app: switches that make this computer visible, four nearby devices with a Send button each, and a recent transfer">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/gnome-send-dark.png">
    <img src="docs/screenshots/gnome-send-light.png" width="32%" alt="Sending a video of 1.29 GB at 61.3 MB/s, with a progress bar and a Cancel button">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/gnome-receive-dark.png">
    <img src="docs/screenshots/gnome-receive-light.png" width="32%" alt="A phone asks to send three files. The window shows the code 4827 to compare, with Accept and Decline buttons">
  </picture>
</p>

These pictures show the GNOME app with example devices. The KDE Plasma app has the same features in Plasma's own look.

## Install

Each [release](https://github.com/v4sj4n/PolyDrop/releases) has these files, for `x86_64` (amd64) and `aarch64` (arm64). They need glibc 2.39 or newer: Ubuntu 24.04, Debian 13, Fedora 40, Arch Linux, or later.

| File | Install or run |
| --- | --- |
| `.deb` | `sudo apt install ./polydrop_*.deb` |
| `.rpm` | `sudo dnf install ./polydrop-*.rpm` |
| `.pkg.tar.zst`, Arch Linux | `sudo pacman -U polydrop-*.pkg.tar.zst` |
| `.AppImage` | `chmod +x PolyDrop-*.AppImage && ./PolyDrop-*.AppImage` |
| `.tar.xz` | Unpack it, then `sudo cp -r PolyDrop-*/usr /` |

The packages and the `tar.xz` contain all three apps. The launcher opens the one for your desktop. On KDE Plasma 6, also install Kirigami and Qt SVG if they are missing: `qml6-module-org-kde-kirigami libqt6svg6` on Debian and Ubuntu, `kf6-kirigami qt6-qtsvg` on Fedora, `kirigami qt6-svg` on Arch.

The AppImage contains only the app for any desktop, and its service ends when you close the window. It does not include the system helpers for fast transfers and AirDrop.

If there is no release yet, or to build the files yourself, run `packaging/build.sh`. They work on systems at least as new as the one that built them.

## Build it on Arch Linux (ARM64 or x86_64)

1.  Install what the build needs. `-Syu` also updates the system, which Arch requires when installing packages:

    ```sh
    sudo pacman -Syu --needed base-devel git rust protobuf dbus cmake clang \
        wayland libxkbcommon libxkbcommon-x11 libxcb fontconfig freetype2 vulkan-icd-loader
    ```

2.  Get the code and build it:

    ```sh
    git clone https://github.com/v4sj4n/PolyDrop.git
    cd PolyDrop
    cargo build --release
    ```

3.  Start the service in one terminal and leave it running:

    ```sh
    ./target/release/polydropd
    ```

4.  Start the app in a second terminal:

    ```sh
    ./target/release/polydrop-ui
    ```

5.  To open the app from your launcher with its icon, run this once from the project folder:

    ```sh
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    mkdir -p "$data/icons" "$data/applications"
    cp -r packaging/icons/hicolor "$data/icons/"
    sed "s|^Exec=.*|Exec=\"$PWD/target/release/polydrop-ui\"|" packaging/PolyDrop.desktop > "$data/applications/PolyDrop.desktop"
    ```

### Native apps for GNOME and KDE

`polydrop-ui` looks the same everywhere. There is also an app for each of the two big desktops, with the same features and that desktop's own look, colors and file chooser. All of them use the same service, so build the one you want and start it in place of `polydrop-ui`:

| Desktop | Extra packages | Build and start | Launcher file |
| --- | --- | --- | --- |
| GNOME | `gtk4 libadwaita` | `cargo run --release -p polydrop-gtk` | `io.github.v4sj4n.PolyDrop.Gtk.desktop` |
| KDE Plasma | `qt6-declarative qt6-svg kirigami` | `cargo run --release -p polydrop-kde` | `io.github.v4sj4n.PolyDrop.Kde.desktop` |

For the launcher, run step 5 with that app and its launcher file. Without the file, the dock shows a generic icon.

Put the phone and computer on the same Wi-Fi network. On a trusted network, allow UDP port 5353 for discovery and TCP port 8898 for incoming transfers. TCP port 8899 lets an accepted Bluetooth transfer switch to the local network.

*   **Phone to computer:** press "Show for 10 minutes", then share a file on the phone with Quick Share and pick the computer.
*   **Computer to phone:** set Quick Share on the phone to receive from everyone. Drop files directly on the phone's card or press "Choose files". You can also drop files elsewhere in the main window, wait for the phone to appear, then press "Send" beside its name.

A file of about 40 MB or more, sent to a phone on the 2.4 GHz band, takes a direct route: the phone opens its own 5 GHz Wi-Fi, the computer joins it, sends, and returns to its network. The computer is away from its own network for about 10 seconds, and the phone may protect the file with that Wi-Fi's password only. 100 MB took 8 to 9 seconds from accepting this way (M5 MacBook Pro and Galaxy S25 Ultra). It needs Bluetooth and NetworkManager. If the phone's Wi-Fi cannot be reached, the file goes through the router and the phone asks a second time. No saved network is changed.

On the 5 GHz band, files of up to about 280 MB stay on your network at first. After a send of 20 MB or more, PolyDrop goes by the speed it measured to that phone. While AirDrop's radio is on, every file stays on your network; [turn it off](#experimental-airdrop-on-apple-silicon-macs) with the optional helper.

Both devices show the same 4-digit code. Decline if the codes differ.

`polydrop-ui` needs no particular desktop: it draws its own window and file browser, and runs on GNOME, KDE and plain window managers, on Wayland and X11.

### From the terminal

`./target/release/polydrop` does the same without a window: `visible 10m`, `hide`, `devices`, `send DEVICE FILE...`, `watch`, `status`, `accept ID`, `reject ID` and `cancel ID`. `devices` lists each device with its protocol, and includes AirDrop while its window is open.

### Turn a protocol off

Settings has a switch for Quick Share and one for AirDrop. In a terminal, use `./target/release/polydrop quick-share off` and `./target/release/polydrop airdrop off`. Turning one off hides this computer on it, stops its search and cancels its running transfers. The choice is remembered. Quick Share keeps its TCP port open while off, and declines every request.

### Experimental AirDrop on Apple Silicon Macs

The controls appear on any Apple Silicon Mac whose Wi-Fi uses the `brcmfmac` driver. That does not mean the radio has been tested on that model. Macs with Apple's own N1 Wi-Fi chip are not supported, because the helper only drives Broadcom chips.

PolyDrop uses [Owly](https://github.com/t4t5/owly) for file transfers and the separate [Omdrop AWDL helper](https://github.com/netmojo-systems/omdrop-awdl) for the radio. The helper needs an Aurora kernel with working AWDL support. Check the [carrier fix](https://github.com/aurora-silicon/linux/pull/8039) if the transmit test fails or `awdl0` never gains carrier. Having the `awdl` driver parameter alone does not prove the radio works.

On an up-to-date Aurora system, install the helper with `sudo pacman -S --needed omdrop-awdl`. PolyDrop's packages add two scripts of its own. When you build from source, install them yourself:

```sh
sudo install -Dm755 packaging/polydrop-radio-off packaging/polydrop-radio-share -t /usr/lib/polydrop/
sudo install -Dm644 packaging/io.github.v4sj4n.PolyDrop.policy -t /usr/share/polkit-1/actions/
```

* `polydrop-radio-off` turns the radio off after a session. Omdrop leaves it on, which slows Wi-Fi down and keeps Quick Share off its fast route.
* `polydrop-radio-share` starts the radio in 10 seconds instead of 23. While a file moves, it gives AirDrop 14 of 16 time slots instead of 4, which raised the speed to a Galaxy S25 Ultra from 5 to 23 MB/s. Other Wi-Fi traffic is slow for that time.

With them installed, a large Quick Share transfer pauses AirDrop and starts it again afterwards for the time it had left.

The optional Bluetooth wake advertisement uses BlueZ, python-dbus and python-gobject. Run PolyDrop as your normal desktop user. Leave other AirDrop apps off.

While the AirDrop window is open and an app or command is searching, PolyDrop connects to every Apple device in range to ask for its name.

1. Turn on **AirDrop · Experimental** in Settings. This only enables the controls.
2. Choose **Show & search for 10 min**. Starting the radio takes about 10 seconds, or some minutes if its first test fails. This makes the Mac visible to everyone nearby and may slow Wi-Fi. Starting AirDrop must wait for active Quick Share transfers.
3. Set the other device to **Everyone for 10 Minutes**. Choose the AirDrop entry to send files or accept a request to receive them. AirDrop has no comparison code. Device names are unverified, so confirm the recipient separately.
   A Galaxy phone leaves its own Wi-Fi while it is being searched for over AirDrop, and returns some seconds after the transfer. Samsung [documents this](https://www.samsung.com/pk/support/mobile-devices/wi-fi-connection-is-disconnected-or-drops-when-enabled-share-with-apple-devices-option-while-using-quick-share/). Quick Share does not have this effect, and is faster. The search ends after 2 minutes; turn AirDrop off and on to search again.
4. Hiding AirDrop, disabling it or reaching the deadline stops its transfers. Quick Share visibility is independent.

The same controls are available in a terminal. Run these from the build directory with `polydropd` running. The visibility command waits for the radio test to finish.

```sh
./polydrop airdrop on
./polydrop --airdrop visible 10m
./polydrop --airdrop devices
./polydrop --airdrop send DEVICE FILE
./polydrop --airdrop hide
./polydrop airdrop off
```

Use `./polydrop status` to check both protocols, and `watch`, `accept`, `reject` and `cancel` as usual. If PolyDrop crashes, Omdrop's advertisement can remain until its deadline. To end that window manually, run `pkexec /usr/lib/omdrop/omdrop-discoverable stop`.

### Faster transfers

* **Quick Share:** PolyDrop sends with BBR, which should cope better with packets lost on Wi-Fi, but only if the kernel has it loaded. Load it now and at every start. Any program may then choose BBR; the system default stays the same:

  ```sh
  sudo install -Dm644 packaging/polydrop-bbr.conf /etc/modules-load.d/polydrop-bbr.conf
  sudo modprobe tcp_bbr
  ```

* **AirDrop:** nearby Apple devices choose one of them to set the time for all. If a stranger's device is chosen, the radios can miss each other. This makes your Mac win, and was needed for reliable transfers in an office. It affects AirDrop only. Undo it by deleting the file:

  ```sh
  echo 600 | sudo tee /etc/omdrop/election-metric
  ```

### If something does not work

For a slow incoming transfer, check the service terminal. It shows the initial connection, any switch from Bluetooth to LAN, the time to the first file chunk and the total time after acceptance. If it starts on Bluetooth and stays there, check that the phone is still on the same Wi-Fi and can reach TCP port 8899.

If a phone is listed but its button is disabled, PolyDrop found it over Bluetooth but not on the Wi-Fi network. Connect both devices to the same Wi-Fi. Office and guest networks often stop devices from seeing each other. To check, use a home network or another router you control.

To see every device with its protocol and address, and which Apple devices in range did not answer, run the service with `--debug`. The output contains device names:

```sh
./target/release/polydropd --debug
```

For detail from inside the Quick Share engine, keep this output. It also contains file names:

```sh
RUST_LOG=info,rqs_lib=debug ./target/release/polydropd 2> polydropd.log
```

## Not done yet

*   Hiding when the screen locks or the computer sleeps. Until then, "until the screen locks" is not offered.
*   Desktop notifications, so requests show only in the app and in `polydrop watch`.
*   Refusing new Bluetooth connections while hidden. Requests that arrive that way are declined.
*   Checking for free disk space, and giving up when a phone goes silent without disconnecting.
*   Text and links, which are declined. Empty files, which cannot be sent.
*   `polydrop doctor`, and tests of AirDrop with Apple devices, and of receiving over it.

## Where things are

| Path | What |
|---|---|
| `crates/polydropd` | The background service. It does all the work |
| `crates/polydrop-gtk` | The app for GNOME |
| `crates/polydrop-kde` | The app for KDE Plasma |
| `crates/polydrop-ui` | The app for any other desktop, made with GPUI |
| `crates/polydrop-client` | What the three apps share |
| `crates/polydrop-cli` | The `polydrop` command |
| `crates/polydrop-dbus` | The D-Bus interface that connects them |
| `vendor/quickshare` | The Quick Share engine, with [PolyDrop's changes](vendor/quickshare/POLYDROP-CHANGES.md) |
| `packaging` | The packages, and the helpers that run as root |
| `bench/phone-test` | Measures the original engine against a phone |

## Privacy and security

*   The computer is hidden until you turn on visibility, and no file is saved until you accept it.
*   Any program running as your user can control PolyDrop, just as it can already read your files.
*   Settings are in `~/.config/polydrop/config.toml` and the last 100 transfers in `~/.local/state/polydrop/history.json`. Delete both folders to remove them.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). The Quick Share engine is [asulwer/rquickshare](https://github.com/asulwer/rquickshare), a fork of [Martichou/rquickshare](https://github.com/Martichou/rquickshare), under GPL-3.0-only. The AirDrop engine is [owly-airdrop](https://github.com/t4t5/owly) under the [MIT license](crates/polydropd/LICENSE-owly). The app uses [GPUI](https://github.com/zed-industries/gpui) and [gpui-component](https://github.com/longbridge/gpui-kit), under Apache-2.0.

Quick Share and AirDrop are names of their owners. PolyDrop is not affiliated with them.
