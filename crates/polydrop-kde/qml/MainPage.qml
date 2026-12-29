import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as Controls
import org.kde.kirigami as Kirigami

Kirigami.ScrollablePage {
    id: page

    required property var app
    readonly property var view: app.view
    readonly property bool online: view.offline === null
    signal settingsRequested

    title: "PolyDrop"
    titleDelegate: RowLayout {
        spacing: Kirigami.Units.largeSpacing
        Kirigami.Icon {
            source: "qrc:/logo.svg"
            isMask: true
            color: Kirigami.Theme.textColor
            implicitWidth: Kirigami.Units.iconSizes.medium
            implicitHeight: implicitWidth
        }
        ColumnLayout {
            spacing: 0
            Kirigami.Heading {
                level: 3
                text: "PolyDrop"
            }
            Controls.Label {
                Layout.fillWidth: true
                visible: page.online
                text: page.view.name
                textFormat: Text.PlainText
                elide: Text.ElideRight
                font: Kirigami.Theme.smallFont
                opacity: 0.75
            }
        }
    }
    actions: Kirigami.Action {
        text: "Settings"
        icon.name: "settings-configure"
        displayHint: Kirigami.DisplayHint.KeepVisible
        shortcut: StandardKey.Preferences
        enabled: page.online && page.app.pageStack.depth === 1
        onTriggered: page.settingsRequested()
    }
    header: Kirigami.InlineMessage {
        type: Kirigami.MessageType.Error
        position: Kirigami.InlineMessage.Position.Header
        // Text with a "<" could count as markup, and this has no switch for plain text.
        text: page.app.problem.replace(/</g, "‹")
        visible: text.length > 0
        actions: Kirigami.Action {
            text: "Dismiss"
            icon.name: "dialog-close"
            onTriggered: page.app.problem = ""
        }
    }

    Kirigami.PlaceholderMessage {
        parent: page
        anchors.centerIn: parent
        width: parent.width - Kirigami.Units.gridUnit * 4
        visible: !page.online
        icon.name: "network-disconnect"
        text: "Service not running"
        explanation: page.view.offline ?? ""
    }

    // A device takes the files that are dropped on it. The rest arrive here.
    DropArea {
        implicitHeight: Math.max(content.implicitHeight, page.flickable.height - Kirigami.Units.gridUnit * 2)
        visible: page.online
        onEntered: drag => drag.accepted = drag.hasUrls
        onDropped: drop => {
            drop.acceptProposedAction();
            page.app.dropped = drop.urls;
        }

        ColumnLayout {
            id: content
            width: Math.min(parent.width, Kirigami.Units.gridUnit * 36)
            anchors.horizontalCenter: parent.horizontalCenter
            spacing: Kirigami.Units.gridUnit

            Section {
                title: "Active transfers"
                visible: page.app.active.length > 0
                Repeater {
                    model: page.app.active
                    TransferRow {
                        required property string modelData
                        required property int index
                        line: index > 0
                        app: page.app
                        list: "active"
                        transferId: modelData
                    }
                }
            }

            Section {
                visible: page.view.quickShare.enabled || page.view.airdrop.enabled
                SwitchRow {
                    visible: page.view.quickShare.enabled
                    title: "Visible to phones"
                    detail: page.view.quickShare.detail
                    on: page.view.quickShare.on
                    enabled: page.view.quickShare.ready
                    onSwitched: on => page.app.setSwitch("visible", on)
                }
                Kirigami.Separator {
                    Layout.fillWidth: true
                    visible: page.view.quickShare.enabled && page.view.airdrop.enabled
                }
                SwitchRow {
                    visible: page.view.airdrop.enabled
                    title: "AirDrop (experimental)"
                    detail: page.view.airdrop.detail
                    on: page.view.airdrop.on
                    enabled: page.view.airdrop.ready
                    onSwitched: on => page.app.setSwitch("airdropVisible", on)
                }
            }

            Section {
                title: page.app.dropped.length > 0 ? "Choose a device" : "Nearby devices"
                RowLayout {
                    visible: page.app.dropped.length > 0
                    spacing: Kirigami.Units.largeSpacing
                    Kirigami.Icon {
                        source: "mail-attachment"
                        implicitWidth: Kirigami.Units.iconSizes.medium
                        implicitHeight: implicitWidth
                    }
                    Controls.Label {
                        Layout.fillWidth: true
                        text: page.app.dropped.length === 1 ? "Send 1 file" : `Send ${page.app.dropped.length} files`
                        font.bold: true
                    }
                    Controls.Button {
                        text: "Cancel"
                        icon.name: "dialog-cancel"
                        onClicked: page.app.dropped = []
                    }
                }
                Kirigami.PlaceholderMessage {
                    Layout.fillWidth: true
                    Layout.margins: Kirigami.Units.largeSpacing
                    visible: page.app.devices.length === 0
                    icon.name: "network-wireless"
                    text: page.view.emptyTitle
                    explanation: page.view.emptyText
                }
                Repeater {
                    model: page.app.devices
                    DeviceRow {
                        required property string modelData
                        required property int index
                        line: index > 0
                        app: page.app
                        deviceId: modelData
                    }
                }
            }

            Section {
                title: "Recent transfers"
                visible: page.app.recent.length > 0
                Repeater {
                    model: page.app.recent
                    TransferRow {
                        required property string modelData
                        required property int index
                        line: index > 0
                        app: page.app
                        list: "recent"
                        transferId: modelData
                    }
                }
            }
        }
    }
}
