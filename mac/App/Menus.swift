import AppKit

@MainActor
enum Menus {
    static func make(_ d: AppDelegate) -> NSMenu {
        let bar = NSMenu()
        func menu(_ title: String, _ items: [NSMenuItem]) -> NSMenu {
            let m = NSMenu(title: title)
            m.items = items
            let i = NSMenuItem()
            i.submenu = m
            bar.addItem(i)
            return m
        }
        func item(_ title: String, _ action: Selector, _ key: String = "", to target: AnyObject? = nil) -> NSMenuItem {
            let i = NSMenuItem(title: title, action: action, keyEquivalent: key)
            i.target = target
            return i
        }
        let others = item("Hide Others", #selector(NSApplication.hideOtherApplications(_:)), "h")
        others.keyEquivalentModifierMask = [.command, .option]
        _ = menu("EyeDM", [
            item("About EyeDM", #selector(NSApplication.orderFrontStandardAboutPanel(_:))),
            .separator(),
            item("Settings…", #selector(AppDelegate.showSettings), ",", to: d),
            item("Connect Your Browser…", #selector(AppDelegate.connectBrowser), to: d),
            .separator(),
            item("Hide EyeDM", #selector(NSApplication.hide(_:)), "h"),
            others,
            item("Show All", #selector(NSApplication.unhideAllApplications(_:))),
            .separator(),
            item("Quit EyeDM", #selector(NSApplication.terminate(_:)), "q"),
        ])
        _ = menu("File", [
            item("Add Download…", #selector(AppDelegate.addDownload), "n", to: d),
            item("Videos of a List…", #selector(AppDelegate.addList), "N", to: d),
            item("Links on a Page…", #selector(AppDelegate.addPage), "L", to: d),
            item("Open Torrent File…", #selector(AppDelegate.openTorrent), "o", to: d),
            item("Remove Finished from List", #selector(AppDelegate.clearFinished), to: d),
            .separator(),
            item("Schedule…", #selector(AppDelegate.showSchedule), to: d),
            item("Shut Down Mac When Finished", #selector(AppDelegate.toggleShutDown), to: d),
            .separator(),
            item("Close Window", #selector(NSWindow.performClose(_:)), "w"),
        ])
        _ = menu("Edit", [
            item("Undo", Selector(("undo:")), "z"),
            item("Redo", Selector(("redo:")), "Z"),
            .separator(),
            item("Cut", #selector(NSText.cut(_:)), "x"),
            item("Copy", #selector(NSText.copy(_:)), "c"),
            item("Paste", #selector(NSText.paste(_:)), "v"),
            item("Select All", #selector(NSText.selectAll(_:)), "a"),
        ])
        NSApp.windowsMenu = menu("Window", [
            item("Minimize", #selector(NSWindow.performMiniaturize(_:)), "m"),
            item("Downloads", #selector(AppDelegate.showMain), "0", to: d),
        ])
        return bar
    }
}
