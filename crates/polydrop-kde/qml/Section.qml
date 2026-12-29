import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

// A title above a card of rows.
ColumnLayout {
    id: section

    property string title
    default property alias rows: content.data

    Layout.fillWidth: true
    spacing: Kirigami.Units.smallSpacing

    Kirigami.Heading {
        Layout.fillWidth: true
        Layout.leftMargin: Kirigami.Units.smallSpacing
        level: 3
        text: section.title
        textFormat: Text.PlainText
        visible: text.length > 0
        elide: Text.ElideRight
    }
    Kirigami.AbstractCard {
        Layout.fillWidth: true
        contentItem: ColumnLayout {
            id: content
            spacing: Kirigami.Units.largeSpacing
        }
    }
}
