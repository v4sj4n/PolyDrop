import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import org.kde.kirigami as Kirigami

DropArea {
    id: row

    required property var app
    required property string deviceId
    // Whether a line parts this row from the one above.
    property bool line: false
    readonly property var device: app.view.devices.find(d => d.id === deviceId)
        ?? ({ id: "", target: "", name: "", icon: "", detail: "", ready: false, protocols: [], protocol: 0 })
    readonly property bool choosing: app.dropped.length > 0

    Layout.fillWidth: true
    implicitHeight: content.implicitHeight

    onEntered: drag => drag.accepted = drag.hasUrls && row.device.ready
    onDropped: drop => {
        drop.acceptProposedAction();
        row.app.send(row.device.target, drop.urls);
    }

    Rectangle {
        anchors.fill: parent
        anchors.margins: 1 - Math.round(Kirigami.Units.largeSpacing / 2)
        radius: Kirigami.Units.cornerRadius
        color: Kirigami.Theme.highlightColor
        opacity: 0.3
        visible: row.containsDrag
    }

    Kirigami.Separator {
        width: parent.width
        y: -Math.round(Kirigami.Units.largeSpacing / 2)
        visible: row.line
    }
    RowLayout {
        id: content
        anchors.fill: parent
        spacing: Kirigami.Units.largeSpacing

        Kirigami.Icon {
            source: row.device.icon
            isMask: true
            color: Kirigami.Theme.textColor
            implicitWidth: Kirigami.Units.iconSizes.medium
            implicitHeight: implicitWidth
        }
        ColumnLayout {
            spacing: 0
            Controls.Label {
                Layout.fillWidth: true
                text: row.device.name
                textFormat: Text.PlainText
                elide: Text.ElideRight
            }
            Controls.Label {
                Layout.fillWidth: true
                text: row.device.detail
                textFormat: Text.PlainText
                wrapMode: Text.Wrap
                font: Kirigami.Theme.smallFont
                opacity: 0.75
            }
        }
        Controls.ComboBox {
            visible: row.device.protocols.length > 1
            Accessible.name: "Send with"
            model: row.device.protocols
            currentIndex: row.device.protocol
            onActivated: at => {
                currentIndex = Qt.binding(() => row.device.protocol);
                row.app.chooseProtocol(row.deviceId, at);
            }
            implicitContentWidthPolicy: Controls.ComboBox.WidestText
        }
        Controls.Button {
            icon.name: "document-send"
            text: row.choosing ? "Send" : "Send…"
            highlighted: row.choosing
            enabled: row.device.ready
            onClicked: row.choosing ? row.app.send(row.device.target, row.app.dropped) : files.open()
        }
    }

    FileDialog {
        id: files
        title: "Send Files"
        fileMode: FileDialog.OpenFiles
        onAccepted: row.app.send(row.device.target, selectedFiles)
    }
}
