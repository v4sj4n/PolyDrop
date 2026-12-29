import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as Controls
import org.kde.kirigami as Kirigami

// A switch that shows the service's state, also when the service refuses a change.
RowLayout {
    id: row

    property string title
    property string detail
    property bool on
    signal switched(bool on)

    Layout.fillWidth: true
    spacing: Kirigami.Units.largeSpacing

    ColumnLayout {
        spacing: 0
        Controls.Label {
            Layout.fillWidth: true
            text: row.title
            textFormat: Text.PlainText
            wrapMode: Text.Wrap
        }
        Controls.Label {
            Layout.fillWidth: true
            text: row.detail
            textFormat: Text.PlainText
            visible: text.length > 0
            wrapMode: Text.Wrap
            font: Kirigami.Theme.smallFont
            opacity: 0.75
        }
    }
    Controls.Switch {
        Accessible.name: row.title
        Accessible.description: row.detail
        checked: row.on
        onToggled: {
            const wanted = checked;
            checked = Qt.binding(() => row.on);
            row.switched(wanted);
        }
    }
}
