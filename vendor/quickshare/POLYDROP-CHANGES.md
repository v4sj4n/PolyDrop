# Changes made by PolyDrop

This folder is a modified copy of [asulwer/rquickshare](https://github.com/asulwer/rquickshare), imported at commit `942de161ff420d9f38944fecf559dcb381ee59fe`. PolyDrop builds only `core_lib`. The license is GPL-3.0-only, in `LICENSE`.

None of these changes has been offered upstream yet.

| Date | Change | Files in `core_lib/src/` |
|---|---|---|
| 2026-12-24 | Incoming files are written to a hidden `.quickshare-*.part` file and get their real name when they are complete. A failed or cancelled transfer deletes them | `utils.rs`, `hdl/info.rs`, `hdl/inbound.rs`, `lib.rs` |
| 2026-12-24 | New Wi-Fi connections are refused while hidden | `manager.rs`, `lib.rs` |
