import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import org.kde.kirigami as Kirigami

// The service stores every setting.
Kirigami.ScrollablePage {
    id: page

    required property var app
    readonly property var view: app.view

    title: "Settings"

    ColumnLayout {
        spacing: Kirigami.Units.gridUnit

        Section {
            title: "This computer"
            ColumnLayout {
                spacing: Kirigami.Units.smallSpacing
                Controls.Label { text: "Device name" }
                RowLayout {
                    Controls.TextField {
                        id: name
                        Layout.fillWidth: true
                        placeholderText: "The computer’s own name"
                        Accessible.name: "Device name"
                        // The name the service had last, to tell a draft from it.
                        property string shown: ""
                        function follow(current) {
                            if (current !== shown) {
                                if (text === shown || text === "") {
                                    text = current;
                                }
                                shown = current;
                            }
                        }
                        readonly property string current: page.view.name
                        onCurrentChanged: follow(current)
                        Component.onCompleted: follow(current)
                        onAccepted: page.app.act("name", text)
                    }
                    Controls.Button {
                        text: "Save"
                        icon.name: "document-save"
                        enabled: name.text !== page.view.name
                        onClicked: page.app.act("name", name.text)
                    }
                }
            }
            Kirigami.Separator { Layout.fillWidth: true }
            RowLayout {
                spacing: Kirigami.Units.largeSpacing
                ColumnLayout {
                    spacing: 0
                    Controls.Label { text: "Download folder" }
                    Controls.Label {
                        Layout.fillWidth: true
                        text: page.view.folder
                        textFormat: Text.PlainText
                        elide: Text.ElideMiddle
                        font: Kirigami.Theme.smallFont
                        opacity: 0.75
                    }
                }
                Controls.Button {
                    text: "Change…"
                    icon.name: "folder-open"
                    onClicked: folder.open()
                }
            }
        }

        Section {
            title: "Sharing"
            SwitchRow {
                title: "Quick Share"
                detail: "Exchange files with Android phones on the same Wi-Fi. For a large file, this computer may join the phone’s own Wi-Fi for a few seconds."
                on: page.view.quickShare.enabled
                onSwitched: on => page.app.setSwitch("quickShare", on)
            }
            Kirigami.Separator { Layout.fillWidth: true }
            SwitchRow {
                title: "Allow Wi-Fi-only protection on hotspots"
                detail: "If the phone offers a hotspot, allow it to use Wi-Fi protection alone. This reduces security. It does not force a hotspot or change LAN encryption."
                on: page.view.hotspot
                enabled: page.view.quickShare.enabled
                onSwitched: on => page.app.setSwitch("hotspot", on)
            }
            Kirigami.Separator { Layout.fillWidth: true }
            SwitchRow {
                title: "AirDrop (experimental)"
                detail: page.view.airdropProblem ?? "Exchange files with Apple devices. It makes this Mac visible to everyone nearby and may slow Wi-Fi. Galaxy phones leave their Wi-Fi meanwhile, so use Quick Share for them."
                on: page.view.airdrop.enabled
                enabled: page.view.airdropProblem === null || page.view.airdrop.enabled
                onSwitched: on => page.app.setSwitch("airdrop", on)
            }
        }

        Section {
            title: "History"
            SwitchRow {
                title: "Remember transfers"
                detail: "Names, sizes and results of the last 100"
                on: page.view.history
                onSwitched: on => page.app.setSwitch("history", on)
            }
            Controls.Button {
                text: "Clear history"
                icon.name: "edit-clear-history"
                onClicked: page.app.act("clearHistory", "")
            }
        }

        Controls.Label {
            Layout.fillWidth: true
            text: `PolyDrop ${Qt.application.version} · GPL-3.0\nQuick Share by asulwer/rquickshare · AirDrop by Owly`
            wrapMode: Text.Wrap
            horizontalAlignment: Text.AlignHCenter
            font: Kirigami.Theme.smallFont
            opacity: 0.75
        }
    }

    FolderDialog {
        id: folder
        title: "Download Folder"
        currentFolder: "file://" + encodeURI(page.view.folder)
        onAccepted: page.app.act("folder", selectedFolder.toString())
    }
}
