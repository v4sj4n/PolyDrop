# Changes made by PolyDrop

This folder is a modified copy of [asulwer/rquickshare](https://github.com/asulwer/rquickshare), imported at commit `942de161ff420d9f38944fecf559dcb381ee59fe`. PolyDrop builds only `core_lib`. The license is GPL-3.0-only, in `LICENSE`.

None of these changes has been offered upstream yet.

| Date | Change | Files in `core_lib/src/` |
|---|---|---|
| 2026-12-24 | Incoming files are written to a hidden `.quickshare-*.part` file and get their real name when they are complete. A failed or cancelled transfer deletes them | `utils.rs`, `hdl/info.rs`, `hdl/inbound.rs`, `lib.rs` |
| 2026-12-24 | New Wi-Fi connections are refused while hidden | `manager.rs`, `lib.rs` |
| 2026-12-24 | Refresh the LAN announcement when discovery sees a Quick Share sender on Linux. Bind before offering the upgrade, handle both signal orders and log receive timing without names or codes | `lib.rs`, `hdl/ble.rs`, `hdl/blea_discovery.rs`, `hdl/blea_l2cap.rs`, `hdl/blea_recv_linux.rs`, `hdl/inbound.rs` |
| 2026-12-24 | Refresh Linux BLE and GATT records on rename, use the current record for new L2CAP connections and update cached mDNS names at unchanged addresses | `lib.rs`, `hdl/blea_recv_linux.rs`, `hdl/blea_l2cap.rs`, `hdl/mdns_discovery.rs` |
| 2026-12-24 | Announce a renamed device under a new endpoint ID, on the network and over Linux BLE, because phones keep the name they first read for an ID. Discovery keeps a peer whose old service expires while a new one has the same address | `lib.rs`, `hdl/mdns.rs`, `hdl/blea_recv_linux.rs`, `hdl/mdns_discovery.rs` |
