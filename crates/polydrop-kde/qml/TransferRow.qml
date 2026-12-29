import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as Controls
import org.kde.kirigami as Kirigami

ColumnLayout {
    id: row

    required property var app
    required property string transferId
    required property string list
    // Whether a line parts this row from the one above.
    property bool line: false
    readonly property var transfer: app.view[list].find(t => t.id === transferId)
        ?? ({ id: "", title: "", files: "", protocol: "", status: "", code: "", asks: false, over: true, running: false, progress: 0, icon: "" })

    Layout.fillWidth: true
    spacing: Kirigami.Units.smallSpacing

    Kirigami.Separator {
        Layout.fillWidth: true
        Layout.bottomMargin: Kirigami.Units.smallSpacing
        visible: row.line
    }
    RowLayout {
        spacing: Kirigami.Units.largeSpacing
        Kirigami.Icon {
            source: row.transfer.icon
            implicitWidth: Kirigami.Units.iconSizes.smallMedium
            implicitHeight: implicitWidth
        }
        Controls.Label {
            Layout.fillWidth: true
            text: row.transfer.title
            textFormat: Text.PlainText
            elide: Text.ElideMiddle
            font.bold: true
            Controls.ToolTip.text: row.transfer.files
            Controls.ToolTip.visible: hover.hovered
            Controls.ToolTip.delay: Kirigami.Units.toolTipDelay
            HoverHandler { id: hover }
        }
        Controls.Label {
            text: row.transfer.protocol
            textFormat: Text.PlainText
            font: Kirigami.Theme.smallFont
            opacity: 0.75
        }
    }
    Controls.Label {
        Layout.fillWidth: true
        text: row.transfer.status
        textFormat: Text.PlainText
        wrapMode: Text.Wrap
        opacity: 0.75
    }
    RowLayout {
        visible: row.transfer.code.length > 0
        spacing: Kirigami.Units.largeSpacing
        Kirigami.Heading {
            text: row.transfer.code
            textFormat: Text.PlainText
            color: Kirigami.Theme.linkColor
            font.bold: true
            font.letterSpacing: 3
        }
        Controls.Label {
            Layout.fillWidth: true
            text: "Check that both devices show this code."
            wrapMode: Text.Wrap
        }
    }
    Controls.ProgressBar {
        Layout.fillWidth: true
        visible: row.transfer.running
        value: row.transfer.progress
        Accessible.name: row.transfer.title
    }
    RowLayout {
        Layout.alignment: Qt.AlignRight
        visible: !row.transfer.over
        Controls.Button {
            visible: row.transfer.asks
            text: "Decline"
            icon.name: "dialog-cancel"
            onClicked: row.app.act("reject", row.transferId)
        }
        Controls.Button {
            visible: row.transfer.asks
            text: "Accept"
            icon.name: "dialog-ok-apply"
            highlighted: true
            onClicked: row.app.act("accept", row.transferId)
        }
        Controls.Button {
            visible: !row.transfer.asks
            text: "Cancel"
            icon.name: "dialog-cancel"
            onClicked: row.app.act("cancel", row.transferId)
        }
    }
}
