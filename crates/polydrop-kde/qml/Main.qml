import QtQuick
import org.kde.kirigami as Kirigami
import io.github.v4sj4n.PolyDrop

Kirigami.ApplicationWindow {
    id: root

    title: "PolyDrop"
    width: Kirigami.Units.gridUnit * 26
    height: Kirigami.Units.gridUnit * 36
    minimumWidth: Kirigami.Units.gridUnit * 18
    minimumHeight: Kirigami.Units.gridUnit * 18

    // One page at a time, whatever the width.
    pageStack.defaultColumnWidth: width
    pageStack.globalToolBar.showNavigationButtons: Kirigami.ApplicationHeaderStyle.ShowBackButton

    readonly property var view: JSON.parse(backend.view)
    property string problem: ""
    // Files dropped beside the devices, waiting for one to be chosen.
    property list<url> dropped: []

    // The IDs of the shown rows. They change only when a row comes, goes or moves, so
    // an update never replaces a button in the middle of a click.
    property var devices: []
    property var active: []
    property var recent: []

    function updateRows() {
        for (const list of ["devices", "active", "recent"]) {
            const ids = view[list].map(item => item.id);
            if (ids.join("\n") !== root[list].join("\n")) {
                root[list] = ids;
            }
        }
        if (view.offline !== null) {
            dropped = [];
            while (pageStack.depth > 1) {
                pageStack.pop();
            }
        }
    }
    onViewChanged: updateRows()

    function act(name, value) {
        problem = "";
        backend.act(name, value);
    }
    function setSwitch(name, on) {
        problem = "";
        backend.setSwitch(name, on);
    }
    function send(device, urls) {
        problem = "";
        dropped = [];
        backend.send(device, JSON.stringify(urls.map(url => url.toString())));
    }
    function chooseProtocol(id, at) {
        backend.chooseProtocol(id, at);
    }

    Backend {
        id: backend
        onRefused: reason => root.problem = reason
        Component.onCompleted: start()
    }
    // The remaining time of visibility changes without any update.
    Timer {
        interval: 5000
        repeat: true
        running: root.view.quickShare.on || root.view.airdrop.on
        onTriggered: backend.refresh()
    }

    pageStack.initialPage: MainPage {
        app: root
        onSettingsRequested: root.pageStack.push(Qt.resolvedUrl("SettingsPage.qml"), { app: root })
    }
}
