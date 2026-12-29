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
| 2026-12-24 | Discovery also tries IPv6 link-local addresses, with their interface, because some phones cannot be reached on IPv4 | `hdl/mdns_discovery.rs` |
| 2026-12-24 | On Linux, the beacon that wakes phones has a new ID for each search and is sent every 100 to 150 ms. TCP sends each frame at once | `hdl/blea.rs`, `manager.rs` |
| 2026-12-24 | Discovery keeps trying a device that announced itself but did not answer, instead of trying once | `hdl/mdns_discovery.rs` |
| 2026-12-24 | On Linux, files are sent with the BBR congestion control when the kernel offers it | `manager.rs`, `Cargo.toml` |
| 2026-12-25 | On Linux, a large file to a phone on 2.4 GHz starts over classic Bluetooth and moves to the phone's own hotspot, which this computer joins through NetworkManager. It leaves its network only after the receiver has accepted and a scan has shown the hotspot, and returns afterwards. If that fails, the send starts again over the shared network | `errors.rs`, `lib.rs`, `manager.rs`, `Cargo.toml`, `hdl/direct_link.rs`, `hdl/rfcomm_send.rs`, `hdl/wifi_join_linux.rs`, `hdl/blea_send.rs`, `hdl/blea_l2cap.rs`, `hdl/blea_discovery.rs`, `hdl/ble_receiver.rs`, `hdl/mdns_discovery.rs`, `hdl/outbound.rs`, `hdl/mod.rs` |
| 2026-12-25 | The request for a faster medium names the mediums and this side's role, and on Linux goes out with the introduction. On Windows, joining a hotspot waits for the receiver to accept; that part has not been compiled here | `proto_src/offline_wire_formats.proto`, `hdl/outbound.rs`, `hdl/wifi_join_win.rs` |
| 2026-12-25 | Discovery pauses its Bluetooth scan during sends over the network as well | `manager.rs` |
| 2026-12-29 | The speed of the last large send through the router decides whether the next one uses the phone's hotspot. Until there is one, 15 MB/s is assumed on 5 GHz instead of 30 | `hdl/direct_link.rs`, `hdl/outbound.rs`, `hdl/wifi_join_linux.rs` |
| 2026-12-29 | On Linux, phones are no longer told that this computer can join a 6 GHz hotspot, because those need WPA3 and the join uses WPA2 | `hdl/outbound.rs` |
| 2026-12-29 | A large send to a phone whose Bluetooth address is still being read waits for it, instead of going over the router | `hdl/blea_discovery.rs`, `hdl/direct_link.rs`, `manager.rs` |
| 2026-12-29 | A test that measures how fast the engine sends to itself, run only on request | `hdl/tests.rs` |
| 2026-12-29 | On Linux, a hotspot that gives no address within 6 seconds is joined a second time before the send goes back to the shared network | `hdl/wifi_join_linux.rs` |
