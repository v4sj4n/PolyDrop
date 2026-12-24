# PolyDrop

A Linux desktop app that exchanges files with nearby Android phones through Quick Share. Nothing needs to be installed on the phone. AirDrop is planned.

**Status: early development.** It has only been tested between two computers so far, not with a real phone. See the [design](docs/designs/project-polydrop.md) and the [plan](docs/starting-plan.md).

## Try it on Arch Linux (ARM64 or x86_64)

1.  Install what the build needs. `-Syu` also updates the system, which Arch requires when installing packages:

    ```sh
    sudo pacman -Syu --needed base-devel git rust protobuf dbus cmake clang \
        wayland libxkbcommon libxkbcommon-x11 libxcb fontconfig freetype2 vulkan-icd-loader
    ```

2.  Get the code and build it:

    ```sh
    git clone -b test https://github.com/v4sj4n/PolyDrop.git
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

Put the phone and the computer on the same Wi-Fi network. If a firewall is on, allow TCP port 8898 and UDP port 5353.

*   **Phone to computer:** press "Show for 10 minutes", then share a file on the phone with Quick Share and pick the computer.
*   **Computer to phone:** set Quick Share on the phone to receive from everyone. When the phone appears, drop files on it or press "Choose files".

Both devices show the same 4-digit code. Decline if the codes differ.

The app needs no particular desktop: it draws its own window and file browser, and runs on GNOME, KDE and plain window managers, on Wayland and X11.

### From the terminal

`./target/release/polydrop` does the same without a window: `visible 10m`, `hide`, `devices`, `send DEVICE FILE...`, `watch`, `status`, `accept ID`, `reject ID` and `cancel ID`.

### If something does not work

Run the service with more detail, and keep the output. It contains file names and device names:

```sh
RUST_LOG=info,rqs_lib=debug ./target/release/polydropd 2> polydropd.log
```

## Not done yet

*   Hiding when the screen locks or the computer sleeps. Until then, "until the screen locks" is not offered.
*   Desktop notifications, so requests show only in the app and in `polydrop watch`.
*   Refusing new Bluetooth connections while hidden. Requests that arrive that way are declined.
*   Checking for free disk space, and giving up when a phone goes silent without disconnecting.
*   Text and links, which are declined. Empty files, which cannot be sent.
*   `polydrop doctor`, an Arch package, and AirDrop.

## Where things are

| Path | What |
|---|---|
| `crates/polydropd` | The background service. It does all the work |
| `crates/polydrop-ui` | The desktop app, made with GPUI |
| `crates/polydrop-cli` | The `polydrop` command |
| `crates/polydrop-dbus` | The D-Bus interface that connects them |
| `vendor/quickshare` | The Quick Share engine, with [PolyDrop's changes](vendor/quickshare/POLYDROP-CHANGES.md) |
| `bench/phone-test` | Measures the original engine against a phone |

## Privacy and security

*   The computer is hidden until you turn on visibility, and no file is saved until you accept it.
*   Any program running as your user can control PolyDrop, just as it can already read your files.
*   Settings are in `~/.config/polydrop/config.toml` and the last 100 transfers in `~/.local/state/polydrop/history.json`. Delete both folders to remove them.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). The Quick Share engine is [asulwer/rquickshare](https://github.com/asulwer/rquickshare), a fork of [Martichou/rquickshare](https://github.com/Martichou/rquickshare), under GPL-3.0-only. The app uses [GPUI](https://github.com/zed-industries/gpui) and [gpui-component](https://github.com/longbridge/gpui-kit), under Apache-2.0.

Quick Share and AirDrop are names of their owners. PolyDrop is not affiliated with them.
