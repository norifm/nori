import UIKit

/// Settings → Servers: the groups and the profiles in no group in their order with their marks, the active
/// one ticked where it stands. A tap switches to it at once; a tap on its mark chooses its icon; holding and
/// dragging one moves it in the order (the core's `profilePlace`), or, let go over the middle of another row,
/// puts it in that group or makes a group of the two, as the core's `profile_drop` says; a swipe renames or forgets it, moves a
/// profile to a group, and opens a profile's scrobbling or a group's members; the last rows add a profile
/// or make a group.
final class ServersPage: TablePage, UITableViewDragDelegate, UITableViewDropDelegate {
    fileprivate struct Saved {
        let id: String
        let label: String
        /// The name it was given; empty, it is called after who signs in or its address.
        let name: String
        let url: String
        let active: Bool
        /// A plugin's profile, which never opens here.
        let waits: Bool
        let kind: String
        let icon: ProfileIcon
        /// What its circle shows for the letter; empty for none.
        let letter: String
        /// The cover its circle shows instead, if any.
        let picture: String?
        /// Whether it keeps a picture the user picked.
        let own: Bool
        /// What dropping it on another row does, by that row's id: "into" its group, "group" the two.
        let drops: [String: String]
        /// A group's members, in order, and the profiles it lacks, `(id, label)`.
        let members: [Member]
        let offered: [(String, String)]
        var group: Bool { kind == "group" }
    }

    private struct Folder {
        let id: String
        let name: String
        let on: Bool
        let tapped: String
    }

    private var servers: [Saved] = []
    private let pictures = ProfilePictures()
    private var folders: [Folder] = []
    private var foldersLoad = 0
    private var switching = false

    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.servers
        dress(tableView)
        pictures.came = { [weak self] in self?.tableView.reloadData() }
        tableView.dragDelegate = self
        tableView.dropDelegate = self
        tableView.dragInteractionEnabled = true
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        load()
    }

    private func load() {
        DispatchQueue.global(qos: .userInitiated).async {
            let rows = dataDirectory().path.withCString { takenJSON(nori_ios_servers($0)) } as? [[String: Any]] ?? []
            let saved = rows.map {
                Saved(id: $0["id"] as? String ?? "",
                      label: ($0["label"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? Say.provider($0["kind"] as? String ?? "").name,
                      name: $0["name"] as? String ?? "",
                      url: $0["url"] as? String ?? "", active: $0["active"] as? Bool ?? false,
                      waits: $0["waits"] as? Bool ?? false, kind: $0["kind"] as? String ?? "",
                      icon: ($0["icon"] as? String).flatMap(ProfileIcon.init(rawValue:)) ?? .letter,
                      letter: $0["letter"] as? String ?? "",
                      picture: $0["picture"] as? String, own: $0["own"] as? Bool ?? false,
                      drops: $0["drops"] as? [String: String] ?? [:],
                      members: Member.all($0["members"]), offered: named($0["offered"]))
            }
            DispatchQueue.main.async {
                self.servers = saved
                self.tableView.reloadData()
            }
        }
        loadFolders()
    }

    private func loadFolders() {
        foldersLoad += 1
        let ticket = foldersLoad
        DispatchQueue.global(qos: .userInitiated).async {
            let rows = takenJSON(nori_ios_music_folders()) as? [[String: Any]] ?? []
            let loaded = rows.map {
                Folder(id: $0["id"] as? String ?? "",
                       name: $0["name"] as? String ?? "",
                       on: $0["on"] as? Bool ?? true,
                       tapped: $0["tapped"] as? String ?? "")
            }
            DispatchQueue.main.async {
                guard self.foldersLoad == ticket else { return }
                self.folders = loaded
                self.tableView.reloadData()
            }
        }
    }

    override func numberOfSections(in tableView: UITableView) -> Int { folders.isEmpty ? 2 : 3 }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        switch section {
        case 0: return servers.count
        case 1: return 2
        default: return folders.count
        }
    }

    override func tableView(_ tableView: UITableView, titleForHeaderInSection section: Int) -> String? {
        section == 2 ? Say.thisProfile : nil
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        if indexPath.section == 2 {
            let cell = row(tableView, id: "folder")
            let f = folders[indexPath.row]
            cell.textLabel?.text = f.name
            let toggle = UISwitch()
            toggle.isOn = f.on
            toggle.onTintColor = Theme.switchOn
            let tapped = f.tapped
            toggle.addAction { [weak self] in
                DispatchQueue.global(qos: .userInitiated).async {
                    _ = "musicFolders".withCString { n in tapped.withCString { v in nori_ios_set(n, v) } }
                    DispatchQueue.main.async { self?.loadFolders() }
                }
            }
            cell.accessoryView = toggle
            cell.selectionStyle = .none
            return cell
        }
        if indexPath.section == 1 {
            let cell = row(tableView, id: "add")
            cell.textLabel?.text = indexPath.row == 0 ? Say.addServer : Say.newGroup
            cell.accessoryType = .disclosureIndicator
            return cell
        }
        let cell = row(tableView, id: "server", style: .subtitle)
        let s = servers[indexPath.row]
        cell.textLabel?.text = s.label
        cell.detailTextLabel?.text = s.waits ? Say.profileWaitsNoPlugins : s.group && s.members.isEmpty ? Say.groupEmpty : s.url.isEmpty ? nil : s.url
        cell.accessoryType = s.active ? .checkmark : .none
        cell.tintColor = Theme.accent
        cell.imageView?.image = ProfileMark.image(s.icon, letter: s.letter, side: ProfileMark.side, group: s.group, picture: pictures.image(s.picture))
        if let mark = cell.imageView, mark.gestureRecognizers?.isEmpty ?? true {
            mark.isUserInteractionEnabled = true
            mark.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tappedMark(_:))))
        }
        cell.accessibilityCustomActions = [SpokenAction(Say.profileIcon) { [weak self] in self?.chooseIcon(s) },
                                           SpokenAction(Say.rename) { [weak self] in self?.rename(s) },
                                           SpokenAction(s.group ? Say.members : Say.scrobbling) { [weak self] in self?.scrobbling(s) }]
        return cell
    }

    @objc private func tappedMark(_ tap: UITapGestureRecognizer) {
        guard let path = tableView.indexPathForRow(at: tap.location(in: tableView)), path.section == 0 else { return }
        chooseIcon(servers[path.row])
    }

    /// A profile's scrobbling; a group's members, which keep their own.
    private func scrobbling(_ s: Saved) {
        navigationController?.pushViewController(s.group ? GroupPage(id: s.id) : ScrobblingPage(id: s.id), animated: true)
    }

    /// Asks a new group's name, makes it and opens its members.
    private func newGroup() {
        askGroupName { [weak self] name in
            DispatchQueue.global(qos: .userInitiated).async {
                let id = dataDirectory().path.withCString { d in name.withCString { taken(nori_ios_new_group(d, $0)) } }
                DispatchQueue.main.async {
                    self?.load()
                    if let id { self?.navigationController?.pushViewController(GroupPage(id: id), animated: true) }
                }
            }
        }
    }

    /// Asks a new group's name; `then` gets it, unless left blank.
    private func askGroupName(_ then: @escaping (String) -> Void) {
        let ask = UIAlertController(title: Say.newGroup, message: nil, preferredStyle: .alert)
        ask.view.tintColor = .black
        ask.addTextField { field in
            field.autocapitalizationType = .words
            field.returnKeyType = .done
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.save, style: .default) { _ in
            let name = (ask.textFields?.first?.text ?? "").trimmingCharacters(in: .whitespaces)
            if !name.isEmpty { then(name) }
        })
        present(ask, animated: true)
    }

    /// Saved profiles `onto` and `id` as a new group, once named; the profile open opened again where that
    /// changed what it plays from.
    private func group(_ onto: String, _ id: String) {
        askGroupName { [weak self] name in
            DispatchQueue.global(qos: .userInitiated).async {
                let reopen = dataDirectory().path.withCString { d in onto.withCString { o in id.withCString { i in name.withCString { nori_ios_group_profiles(d, o, i, $0) } } } } == 1
                let failed = reopen ? Core.reopen() : nil
                DispatchQueue.main.async {
                    if reopen { Core.shared.opened() }
                    if let failed { Toast.show(failed) }
                    self?.load()
                }
            }
        }
    }

    private func chooseIcon(_ s: Saved) {
        navigationController?.pushViewController(ProfileIconPage(s), animated: true)
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        if indexPath.section == 1 {
            if indexPath.row == 0 { navigationController?.pushViewController(LoginPage(), animated: true) } else { newGroup() }
            return
        }
        guard indexPath.section == 0 else { return }
        let s = servers[indexPath.row]
        guard !s.active, !switching else { return }
        switchTo { dataDirectory().path.withCString { d in s.id.withCString { _ = nori_ios_pick_server(d, $0) } } }
    }

    override func tableView(_ tableView: UITableView, canEditRowAt indexPath: IndexPath) -> Bool {
        indexPath.section == 0
    }

    override func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        guard indexPath.section == 0, !switching else { return nil }
        let s = servers[indexPath.row]
        let forget = UIContextualAction(style: .destructive, title: Say.forget) { [weak self] _, _, done in
            done(false)
            self?.forget(s)
        }
        let rename = UIContextualAction(style: .normal, title: Say.rename) { [weak self] _, _, done in
            done(true)
            self?.rename(s)
        }
        rename.backgroundColor = Theme.secondary
        let scrobbling = UIContextualAction(style: .normal, title: s.group ? Say.members : Say.scrobbling) { [weak self] _, _, done in
            done(true)
            self?.scrobbling(s)
        }
        scrobbling.backgroundColor = Theme.secondary
        var all = [forget, rename, scrobbling]
        if !s.group {
            let move = UIContextualAction(style: .normal, title: Say.moveToGroup) { [weak self] _, _, done in
                done(true)
                guard let self else { return }
                moveToGroup(s.id, from: self) { self.load() }
            }
            move.backgroundColor = Theme.secondary
            all.append(move)
        }
        let actions = UISwipeActionsConfiguration(actions: all)
        actions.performsFirstActionWithFullSwipe = false
        return actions
    }

    /// Asks for `s`'s new name; left blank, it is called after who signs in or its address again.
    private func rename(_ s: Saved) {
        let ask = UIAlertController(title: Say.renameServer, message: nil, preferredStyle: .alert)
        ask.view.tintColor = .black
        ask.addTextField { field in
            field.text = s.name
            field.placeholder = s.label
            field.autocapitalizationType = .words
            field.clearButtonMode = .whileEditing
            field.returnKeyType = .done
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.save, style: .default) { [weak self] _ in
            let name = ask.textFields?.first?.text ?? ""
            DispatchQueue.global(qos: .userInitiated).async {
                dataDirectory().path.withCString { d in s.id.withCString { i in name.withCString { nori_ios_rename_server(d, i, $0) } } }
                DispatchQueue.main.async { self?.load() }
            }
        })
        present(ask, animated: true)
    }

    private func forget(_ s: Saved) {
        guard !switching else { return }
        let sheet = Sheet(Say.forgetServer(s.label), Say.forgetServerNote)
        sheet.add(Say.forget, destructive: true) { [weak self] in
            let forget = { dataDirectory().path.withCString { d in s.id.withCString { nori_ios_remove_server(d, $0) } } }
            if s.active {
                self?.switchTo { if forget() == -1 { DispatchQueue.main.async { Toast.show(Say.profilesUnsaved) } } }
            } else {
                DispatchQueue.global(qos: .userInitiated).async {
                    let forgot = forget()
                    // A member of the group in use: the group opens again without it.
                    if forgot == 1 { Core.reopen() }
                    DispatchQueue.main.async {
                        if forgot == -1 { Toast.show(Say.profilesUnsaved) }
                        self?.load()
                    }
                }
            }
        }
        sheet.show(from: self)
    }

    // MARK: moving a server: held and dragged among the saved ones

    func tableView(_ tableView: UITableView, itemsForBeginning session: UIDragSession, at indexPath: IndexPath) -> [UIDragItem] {
        guard indexPath.section == 0, !switching else { return [] }
        let item = UIDragItem(itemProvider: NSItemProvider())
        item.localObject = servers[indexPath.row].id
        return [item]
    }

    /// The held row and the row it is over the middle of, where the core takes that drop; nil elsewhere,
    /// where letting go moves it in the order.
    private func dropTarget(_ session: UIDropSession) -> (held: Saved, onto: Saved)? {
        let at = session.location(in: tableView)
        guard let held = session.localDragSession?.items.first?.localObject as? String,
              let s = servers.first(where: { $0.id == held }),
              let path = tableView.indexPathForRow(at: at), path.section == 0, path.row < servers.count else { return nil }
        let row = tableView.rectForRow(at: path)
        let onto = servers[path.row]
        guard s.drops[onto.id] != nil, at.y > row.minY + row.height * dropEdge, at.y < row.maxY - row.height * dropEdge else { return nil }
        return (s, onto)
    }

    /// How much of a row's height, at its top and bottom, places a held row beside it rather than on it.
    private let dropEdge: CGFloat = 0.25

    func tableView(_ tableView: UITableView, dropSessionDidUpdate session: UIDropSession, withDestinationIndexPath destination: IndexPath?) -> UITableViewDropProposal {
        guard session.localDragSession != nil, destination?.section == 0 else { return UITableViewDropProposal(operation: .forbidden) }
        return UITableViewDropProposal(operation: .move, intent: dropTarget(session) == nil ? .insertAtDestinationIndexPath : .insertIntoDestinationIndexPath)
    }

    func tableView(_ tableView: UITableView, performDropWith coordinator: UITableViewDropCoordinator) {
        guard coordinator.proposal.intent == .insertIntoDestinationIndexPath, let target = dropTarget(coordinator.session) else { return }
        switch target.held.drops[target.onto.id] {
        case "into": moveToGroup(target.held.id, to: target.onto.id, from: self) { [weak self] in self?.load() }
        case "group": group(target.onto.id, target.held.id)
        default: break
        }
    }

    override func tableView(_ tableView: UITableView, canMoveRowAt indexPath: IndexPath) -> Bool {
        indexPath.section == 0
    }

    override func tableView(_ tableView: UITableView, targetIndexPathForMoveFromRowAt source: IndexPath, toProposedIndexPath proposed: IndexPath) -> IndexPath {
        proposed.section == 0 ? proposed : IndexPath(row: servers.count - 1, section: 0)
    }

    override func tableView(_ tableView: UITableView, moveRowAt source: IndexPath, to destination: IndexPath) {
        guard source != destination else { return }
        let moved = servers.remove(at: source.row)
        servers.insert(moved, at: destination.row)
        let place = "\(moved.id):\(destination.row)"
        DispatchQueue.global(qos: .userInitiated).async {
            _ = "profilePlace".withCString { n in place.withCString { v in nori_ios_set(n, v) } }
            DispatchQueue.main.async { self.load() }
        }
    }

    /// Runs `change` on the saved list, then reopens on whichever server is active after it.
    private func switchTo(_ change: @escaping () -> Void) {
        switching = true
        foldersLoad += 1
        folders = []
        tableView.reloadData()
        let spinner = UIActivityIndicatorView(style: Theme.dark ? .white : .gray)
        spinner.startAnimating()
        nameEnd = [spinner]
        DispatchQueue.global(qos: .userInitiated).async {
            change()
            Core.reopen()
            DispatchQueue.main.async {
                self.switching = false
                self.nameEnd = []
                self.load()
            }
        }
    }
}

/// Saved profile `id`'s Move to group, a sheet of the groups it can go into and No group for a member
/// ([placeProfile]); `to` goes to that group at once, empty for No group.
private func moveToGroup(_ id: String, to: String? = nil, from host: UIViewController, done: @escaping () -> Void) {
    DispatchQueue.global(qos: .userInitiated).async {
        let places = dataDirectory().path.withCString { d in id.withCString { takenJSON(nori_ios_profile_places(d, $0)) } } as? [[String: Any]] ?? []
        DispatchQueue.main.async {
            if let to {
                if let place = places.first(where: { $0["id"] as? String ?? "" == to }) {
                    placeProfile(id, to, empties: place["empties"] as? String, emptied: place["emptied"] as? [String] ?? [], from: host, done: done)
                }
                return
            }
            let sheet = Sheet(Say.moveToGroup, nil)
            for place in places {
                let group = place["id"] as? String ?? ""
                sheet.add(group.isEmpty ? Say.noGroup : place["label"] as? String ?? "") {
                    placeProfile(id, group, empties: place["empties"] as? String, emptied: place["emptied"] as? [String] ?? [], from: host, done: done)
                }
            }
            sheet.show(from: host)
        }
    }
}

/// Saved profile `id` moved into `group`, or out of every group for an empty one; one leaving the groups
/// `empties` names (`emptied`, by id) without members asks first to forget them. Then `done`, the profile
/// open opened again where the move changed what it plays from. Profiles changed since the user agreed:
/// Move to group asks again.
private func placeProfile(_ id: String, _ group: String, empties: String?, emptied: [String], from host: UIViewController, done: @escaping () -> Void) {
    let move = {
        DispatchQueue.global(qos: .userInitiated).async {
            let agreed = emptied.joined(separator: "\n")
            let placed = dataDirectory().path.withCString { d in id.withCString { i in group.withCString { g in agreed.withCString { nori_ios_place_profile(d, i, g, $0) } } } }
            let reopen = placed == 1
            let failed = reopen ? Core.reopen() : nil
            DispatchQueue.main.async {
                if reopen { Core.shared.opened() }
                if let failed { Toast.show(failed) }
                if placed == 2 { return moveToGroup(id, to: group, from: host, done: done) }
                if placed == -1 { Toast.show(Say.profilesUnsaved) }
                done()
            }
        }
    }
    guard let empties else { return move() }
    let ask = Sheet(Say.forgetServer(empties), Say.forgetServerNote)
    ask.add(Say.forget, destructive: true) { move() }
    ask.show(from: host)
}

/// `(id, label)` pairs from the core's `[{id, label}]`.
private func named(_ rows: Any?) -> [(String, String)] {
    (rows as? [[String: Any]] ?? []).map { ($0["id"] as? String ?? "", $0["label"] as? String ?? "") }
}

/// A group's members, as Android's group sheet lists them: each opened on its own by a tap, with a swipe
/// editing it, moving it up or down or taking it out, then a row adding a saved profile the group lacks
/// or signing in to a new one. A member held and dragged moves among the members, or, let go on No group
/// (shown in the last row's place while one is held), goes back on its own; the last one going asks first
/// to remove the group.
final class GroupPage: TablePage, UITableViewDragDelegate, UITableViewDropDelegate {
    private let group: String
    private var members: [Member] = []
    private let pictures = ProfilePictures()
    /// The member in use, if one is.
    private var inUse: String?
    private var offered: [(String, String)] = []
    /// The member held, while one is dragged.
    private var held: String? {
        didSet { if held != oldValue { tableView.reloadSections(IndexSet(integer: 1), with: .none) } }
    }

    init(id: String) {
        group = id
        super.init(style: .grouped)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        dress(tableView)
        pictures.came = { [weak self] in self?.tableView.reloadData() }
        tableView.dragDelegate = self
        tableView.dropDelegate = self
        tableView.dragInteractionEnabled = true
    }

    /// Read again on coming back from a member's Edit or a new member's sign-in.
    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        load()
    }

    private func load() {
        let id = group
        DispatchQueue.global(qos: .userInitiated).async {
            let rows = dataDirectory().path.withCString { takenJSON(nori_ios_servers($0)) } as? [[String: Any]] ?? []
            let row = rows.first { $0["id"] as? String == id }
            DispatchQueue.main.async {
                // Forgotten with its last member: back to the profiles.
                guard let row else { self.navigationController?.popViewController(animated: true); return }
                self.title = row["label"] as? String
                self.members = Member.all(row["members"])
                self.inUse = self.members.first { $0.active }?.id
                self.offered = named(row["offered"])
                self.tableView.reloadData()
            }
        }
    }

    /// Member `member` added (`by` 0) or moved `by` places; the group, in use, takes one added
    /// in place, playing on, and opens again otherwise.
    private func change(_ member: String, by: Int32) {
        let id = group
        DispatchQueue.global(qos: .userInitiated).async {
            let kept = dataDirectory().path.withCString { d in id.withCString { g in member.withCString { nori_ios_group_member(d, g, $0, by) } } } == 1
            let active = !kept && (dataDirectory().path.withCString { takenJSON(nori_ios_servers($0)) } as? [[String: Any]] ?? []).contains { $0["id"] as? String == id && $0["active"] as? Bool == true }
            let failed = active ? Core.reopen() : nil
            DispatchQueue.main.async {
                if active || kept { Core.shared.opened() }
                if let failed { Toast.show(failed) }
                self.load()
            }
        }
    }

    override func numberOfSections(in tableView: UITableView) -> Int { 2 }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        section == 0 ? members.count : 1
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = row(tableView, id: indexPath.section == 0 ? "member" : "add")
        let member = indexPath.section == 0 ? members[indexPath.row] : nil
        cell.textLabel?.text = member?.label ?? (held == nil ? Say.addMember : Say.noGroup)
        cell.imageView?.image = member.map { ProfileMark.image($0.icon, letter: $0.letter, side: ProfileMark.side, picture: pictures.image($0.picture)) }
        let on = member?.active == true
        cell.accessoryType = indexPath.section == 0 ? (on ? .checkmark : .none) : (held == nil ? .disclosureIndicator : .none)
        cell.selectionStyle = on ? .none : .default
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        guard indexPath.section == 1 else { return open(members[indexPath.row].id) }
        let sheet = Sheet(Say.addMember, nil)
        for (id, label) in offered {
            sheet.add(label) { [weak self] in self?.change(id, by: 0) }
        }
        let group = self.group
        sheet.add(Say.sourceSignIn) { [weak self] in
            self?.navigationController?.pushViewController(LoginPage(memberOf: group), animated: true)
        }
        sheet.show(from: self)
    }

    /// Member `id` opened on its own, as a profile in no group opens from the profiles.
    private func open(_ id: String) {
        guard id != inUse else { return }
        DispatchQueue.global(qos: .userInitiated).async {
            dataDirectory().path.withCString { d in id.withCString { _ = nori_ios_pick_server(d, $0) } }
            let failed = Core.reopen()
            DispatchQueue.main.async {
                Core.shared.opened()
                if let failed { Toast.show(failed) }
                self.load()
            }
        }
    }

    // MARK: a member held and dragged: among the members, or out of the group on No group

    func tableView(_ tableView: UITableView, itemsForBeginning session: UIDragSession, at indexPath: IndexPath) -> [UIDragItem] {
        guard indexPath.section == 0 else { return [] }
        let item = UIDragItem(itemProvider: NSItemProvider())
        item.localObject = members[indexPath.row].id
        return [item]
    }

    func tableView(_ tableView: UITableView, dragSessionWillBegin session: UIDragSession) {
        held = session.items.first?.localObject as? String
    }

    func tableView(_ tableView: UITableView, dragSessionDidEnd session: UIDragSession) {
        held = nil
    }

    func tableView(_ tableView: UITableView, dropSessionDidUpdate session: UIDropSession, withDestinationIndexPath destination: IndexPath?) -> UITableViewDropProposal {
        guard session.localDragSession != nil, let destination else { return UITableViewDropProposal(operation: .forbidden) }
        return UITableViewDropProposal(operation: .move, intent: destination.section == 0 ? .insertAtDestinationIndexPath : .insertIntoDestinationIndexPath)
    }

    func tableView(_ tableView: UITableView, performDropWith coordinator: UITableViewDropCoordinator) {
        guard coordinator.destinationIndexPath?.section == 1, let id = coordinator.session.localDragSession?.items.first?.localObject as? String else { return }
        moveToGroup(id, to: "", from: self) { [weak self] in self?.load() }
    }

    override func tableView(_ tableView: UITableView, canMoveRowAt indexPath: IndexPath) -> Bool { indexPath.section == 0 }

    override func tableView(_ tableView: UITableView, targetIndexPathForMoveFromRowAt source: IndexPath, toProposedIndexPath proposed: IndexPath) -> IndexPath {
        proposed.section == 0 ? proposed : IndexPath(row: members.count - 1, section: 0)
    }

    override func tableView(_ tableView: UITableView, moveRowAt source: IndexPath, to destination: IndexPath) {
        guard source != destination else { return }
        let moved = members.remove(at: source.row)
        members.insert(moved, at: destination.row)
        change(moved.id, by: Int32(destination.row - source.row))
    }

    override func tableView(_ tableView: UITableView, canEditRowAt indexPath: IndexPath) -> Bool { indexPath.section == 0 }

    override func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        guard indexPath.section == 0 else { return nil }
        let (id, label) = (members[indexPath.row].id, members[indexPath.row].label)
        var actions = [UIContextualAction(style: .destructive, title: Say.removeFromGroup) { [weak self] _, _, done in
            done(true)
            guard let self else { return }
            moveToGroup(id, to: "", from: self) { self.load() }
        }]
        let edit = UIContextualAction(style: .normal, title: Say.edit) { [weak self] _, _, done in
            done(true)
            self?.navigationController?.pushViewController(LoginPage(editing: id, label: label), animated: true)
        }
        edit.backgroundColor = Theme.secondary
        actions.append(edit)
        let move = UIContextualAction(style: .normal, title: Say.moveToGroup) { [weak self] _, _, done in
            done(true)
            guard let self else { return }
            moveToGroup(id, from: self) { self.load() }
        }
        move.backgroundColor = Theme.secondary
        actions.append(move)
        for (by, words) in [(Int32(1), Say.moveDown), (Int32(-1), Say.moveUp)] where (by > 0 ? indexPath.row < members.count - 1 : indexPath.row > 0) {
            let move = UIContextualAction(style: .normal, title: words) { [weak self] _, _, done in
                done(true)
                self?.change(id, by: by)
            }
            move.backgroundColor = Theme.secondary
            actions.append(move)
        }
        let swipe = UISwipeActionsConfiguration(actions: actions)
        swipe.performsFirstActionWithFullSwipe = false
        return swipe
    }
}

/// A group's member as its page lists it: its circle, and whether it is the one in use.
struct Member {
    let id: String
    let label: String
    let active: Bool
    let icon: ProfileIcon
    let letter: String
    let picture: String?

    /// The core's `members` rows.
    static func all(_ rows: Any?) -> [Member] {
        (rows as? [[String: Any]] ?? []).map {
            Member(id: $0["id"] as? String ?? "", label: $0["label"] as? String ?? "", active: $0["active"] as? Bool ?? false,
                   icon: ($0["icon"] as? String).flatMap(ProfileIcon.init(rawValue:)) ?? .letter,
                   letter: $0["letter"] as? String ?? "", picture: $0["picture"] as? String)
        }
    }
}

/// The pictures a page's profile circles show, each asked of the covers once and kept while the page is;
/// `came` runs as one comes.
final class ProfilePictures {
    private var images: [String: UIImage] = [:]
    private var asked: Set<String> = []
    var came: () -> Void = {}

    /// Cover `id` for a circle, once it has come; nil for none, or while it comes.
    func image(_ id: String?) -> UIImage? {
        guard let id else { return nil }
        if let image = images[id] { return image }
        if asked.insert(id).inserted {
            _ = Core.shared.cover(id, px: Int(ProfileMark.side * UIScreen.main.scale)) { [weak self] image, standIn in
                guard let self, let image, !standIn else { return }
                self.images[id] = image
                self.came()
            }
        }
        return nil
    }
}

/// What a profile's circle shows (`ProfileIcon` in the settings), by the id the core gives it.
enum ProfileIcon: String {
    case letter, provider, sing, surprise, talking
    case lookUp = "look-up"
    case satisfied, think
    /// A picture the user picked, never among `all`: offered by a profile that keeps one.
    case picture

    /// Every icon, in the picker's order.
    static let all = (takenJSON(nori_ios_profile_icons()) as? [String] ?? []).compactMap(ProfileIcon.init(rawValue:))
}

/// A profile's mark on a circle, as its icon says: its picture (`picture`, once it has come), its letter,
/// its provider's mark (the server's glyph: the iPod has no plugin icons; people for a group), or a face.
/// With no letter to show, the provider's.
enum ProfileMark {
    /// A profile row's.
    static let side: CGFloat = 36

    static func image(_ icon: ProfileIcon, letter: String, side: CGFloat, group: Bool = false, picture: UIImage? = nil) -> UIImage {
        UIGraphicsImageRenderer(size: CGSize(width: side, height: side)).image { _ in
            let circle = UIBezierPath(ovalIn: CGRect(x: 0, y: 0, width: side, height: side))
            if let picture {
                circle.addClip()
                picture.draw(in: circle.bounds)
                return
            }
            Theme.track.setFill()
            circle.fill()
            if icon == .letter || icon == .picture, !letter.isEmpty {
                let text = NSAttributedString(string: letter, attributes: [.font: Fonts.font(side * 0.42, .semibold), .foregroundColor: Theme.label])
                let size = text.size()
                text.draw(at: CGPoint(x: (side - size.width) / 2, y: (side - size.height) / 2))
            } else {
                Glyph.draw(group && icon == .provider ? Iconoir.community : glyph(icon), side * 0.6).tinted(Theme.label).draw(at: CGPoint(x: side * 0.2, y: side * 0.2))
            }
        }
    }

    private static func glyph(_ icon: ProfileIcon) -> [GlyphPart] {
        switch icon {
        case .sing: return Iconoir.emojiSingRight
        case .surprise: return Iconoir.emojiSurpriseAlt
        case .talking: return Iconoir.emojiTalkingHappy
        case .lookUp: return Iconoir.emojiLookUp
        case .satisfied: return Iconoir.emojiSatisfied
        case .think: return Iconoir.emojiThinkRight
        case .letter, .provider, .picture: return Iconoir.server
        }
    }
}

/// A profile's icon: every one its circle can show, as it would show it, the chosen one ticked, and its
/// own picture where it keeps one. A tap keeps it and goes back; Choose picture takes one from the photos,
/// the page open until it is kept (or says why not); Remove picture goes back to the letter.
final class ProfileIconPage: TablePage, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
    private let profile: ServersPage.Saved
    private var chosen: ProfileIcon
    private let icons: [ProfileIcon]
    private let pictures = ProfilePictures()

    fileprivate init(_ profile: ServersPage.Saved) {
        self.profile = profile
        chosen = profile.icon
        icons = ProfileIcon.all + (profile.own ? [.picture] : [])
        super.init(style: .grouped)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.profileIcon
        dress(tableView)
        pictures.came = { [weak self] in self?.tableView.reloadData() }
    }

    override func numberOfSections(in tableView: UITableView) -> Int { 2 }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        section == 0 ? icons.count : profile.own ? 2 : 1
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        guard indexPath.section == 0 else {
            let cell = row(tableView, id: "picture")
            cell.textLabel?.text = indexPath.row == 0 ? Say.choosePicture : Say.removePicture
            return cell
        }
        let cell = row(tableView, id: "icon")
        let icon = icons[indexPath.row]
        // The picture the circle shows now, on the row that shows it: its own on the picture's, the account's on the letter's.
        let picture = icon == .picture || (icon == .letter && profile.icon == .letter) ? pictures.image(profile.picture) : nil
        cell.imageView?.image = ProfileMark.image(icon, letter: profile.letter, side: ProfileMark.side, picture: picture)
        cell.textLabel?.text = Say.profileIconName(icon, provider: Say.provider(profile.kind).name)
        cell.accessoryType = icon == chosen ? .checkmark : .none
        cell.tintColor = Theme.accent
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        if indexPath.section == 1, indexPath.row == 0 {
            let picker = UIImagePickerController()
            picker.sourceType = .photoLibrary
            picker.mediaTypes = ["public.image"]
            picker.delegate = self
            return present(picker, animated: true)
        }
        chosen = indexPath.section == 0 ? icons[indexPath.row] : .letter
        tableView.reloadData()
        let (id, icon) = (profile.id, chosen.rawValue)
        DispatchQueue.global(qos: .userInitiated).async {
            dataDirectory().path.withCString { d in id.withCString { i in icon.withCString { nori_ios_set_server_icon(d, i, $0) } } }
            DispatchQueue.main.async { self.navigationController?.popViewController(animated: true) }
        }
    }

    func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
        picker.dismiss(animated: true)
    }

    func imagePickerController(_ picker: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]) {
        picker.dismiss(animated: true)
        // The picker's file lasts only as long as this call: the core reads a copy of it.
        guard let file = info[.imageURL] as? URL else { return Toast.show(Say.pictureError(2)) }
        let copy = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + "." + file.pathExtension)
        guard (try? FileManager.default.copyItem(at: file, to: copy)) != nil else { return Toast.show(Say.pictureError(2)) }
        let id = profile.id
        DispatchQueue.global(qos: .userInitiated).async {
            let failed = dataDirectory().path.withCString { d in id.withCString { i in copy.path.withCString { nori_ios_profile_picture(d, i, $0) } } }
            try? FileManager.default.removeItem(at: copy)
            DispatchQueue.main.async {
                guard failed == 0 else { return Toast.show(Say.pictureError(failed)) }
                self.navigationController?.popViewController(animated: true)
            }
        }
    }
}

/// A profile's scrobbling accounts, whatever it plays from: each with its switch, a swipe removes it; the
/// last rows add one, signed in by the core (`Client::sign_in_scrobbler`), Last.fm after its page allowed
/// nori in Safari (`Client::scrobbler_approval`).
final class ScrobblingPage: TablePage {
    private struct Account {
        let id: String
        let kind: String
        let detail: String
        let on: Bool
    }

    /// A kind of account to add: the fields it asks, by id; whether it signs in on its page; where its
    /// fields come from, if anywhere.
    private struct Kind {
        let id: String
        let fields: [String]
        let browser: Bool
        let help: URL?
    }

    private let profile: String
    /// The server itself, first: 1 told what plays, 0 not, -1 where it takes none.
    private var itself: Int32 = -1
    private var accounts: [Account] = []
    private let kinds: [Kind] = (takenJSON(nori_ios_scrobbler_kinds()) as? [[String: Any]] ?? []).map {
        Kind(id: $0["kind"] as? String ?? "", fields: ($0["fields"] as? [[String: Any]] ?? []).map { $0["id"] as? String ?? "" },
             browser: $0["signIn"] as? String == "browser", help: ($0["help"] as? String).flatMap(URL.init(string:)))
    }

    init(id: String) {
        profile = id
        super.init(style: .grouped)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.scrobbling
        dress(tableView)
        load()
    }

    private func load() {
        let id = profile
        DispatchQueue.global(qos: .userInitiated).async {
            let rows = dataDirectory().path.withCString { d in id.withCString { takenJSON(nori_ios_scrobblers(d, $0)) } } as? [[String: Any]] ?? []
            let itself = dataDirectory().path.withCString { d in id.withCString { nori_ios_scrobble_itself(d, $0) } }
            let accounts = rows.map {
                Account(id: $0["id"] as? String ?? "", kind: $0["kind"] as? String ?? "",
                        detail: [$0["user"] as? String ?? "", $0["host"] as? String ?? ""].filter { !$0.isEmpty }.joined(separator: " · "),
                        on: $0["on"] as? Bool ?? false)
            }
            DispatchQueue.main.async {
                self.itself = itself
                self.accounts = accounts
                self.tableView.reloadData()
            }
        }
    }

    override func numberOfSections(in tableView: UITableView) -> Int { 2 }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        section == 0 ? first + accounts.count : kinds.count
    }

    /// Rows before the accounts: the server itself, where it takes plays.
    private var first: Int { itself >= 0 ? 1 : 0 }

    override func tableView(_ tableView: UITableView, titleForHeaderInSection section: Int) -> String? {
        section == 1 ? Say.addScrobblerTitle : nil
    }

    override func tableView(_ tableView: UITableView, titleForFooterInSection section: Int) -> String? {
        section == 1 ? Say.scrobblingNote : nil
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        if indexPath.section == 1 {
            let cell = row(tableView, id: "add", style: .subtitle)
            let kind = kinds[indexPath.row].id
            cell.textLabel?.text = Say.scrobbler(kind)
            cell.detailTextLabel?.text = Say.scrobblerCost(kind)
            cell.accessoryType = .disclosureIndicator
            return cell
        }
        if indexPath.row < first {
            let cell = row(tableView, id: "itself", style: .subtitle)
            cell.textLabel?.text = Say.scrobblerServer
            cell.detailTextLabel?.text = Say.scrobblerBuiltIn
            let toggle = UISwitch()
            toggle.isOn = itself == 1
            toggle.onTintColor = Theme.switchOn
            let id = profile
            toggle.addAction { [weak self] in
                let on: Int32 = toggle.isOn ? 1 : 0
                DispatchQueue.global(qos: .userInitiated).async {
                    dataDirectory().path.withCString { d in id.withCString { nori_ios_switch_scrobble_itself(d, $0, on) } }
                    DispatchQueue.main.async { self?.load() }
                }
            }
            cell.accessoryView = toggle
            cell.selectionStyle = .none
            return cell
        }
        let cell = row(tableView, id: "account", style: .subtitle)
        let a = accounts[indexPath.row - first]
        cell.textLabel?.text = Say.scrobbler(a.kind)
        cell.detailTextLabel?.text = a.detail
        let toggle = UISwitch()
        toggle.isOn = a.on
        toggle.onTintColor = Theme.switchOn
        let (id, account) = (profile, a.id)
        toggle.addAction { [weak self] in
            let on: Int32 = toggle.isOn ? 1 : 0
            DispatchQueue.global(qos: .userInitiated).async {
                dataDirectory().path.withCString { d in id.withCString { i in account.withCString { nori_ios_switch_scrobbler(d, i, $0, on) } } }
                DispatchQueue.main.async { self?.load() }
            }
        }
        cell.accessoryView = toggle
        cell.selectionStyle = .none
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        if indexPath.section == 1 { add(kinds[indexPath.row]) }
    }

    override func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        guard indexPath.section == 0, indexPath.row >= first else { return nil }
        let (id, account) = (profile, accounts[indexPath.row - first].id)
        let remove = UIContextualAction(style: .destructive, title: Say.remove) { [weak self] _, _, done in
            done(true)
            DispatchQueue.global(qos: .userInitiated).async {
                dataDirectory().path.withCString { d in id.withCString { i in account.withCString { nori_ios_remove_scrobbler(d, i, $0) } } }
                DispatchQueue.main.async { self?.load() }
            }
        }
        return UISwipeActionsConfiguration(actions: [remove])
    }

    /// Asks for the fields a `kind` account signs in with, then signs in, or for one signing in on its
    /// page opens it first; a failure says why and asks again.
    private func add(_ kind: Kind, failed: String? = nil) {
        let ask = UIAlertController(title: Say.addScrobbler(kind.id), message: failed ?? Say.scrobblerHint(kind.id), preferredStyle: .alert)
        ask.view.tintColor = .black
        for id in kind.fields {
            ask.addTextField { field in
                field.placeholder = Say.scrobblerField(id)
                field.isSecureTextEntry = ["token", "secret", "password"].contains(id)
                field.autocapitalizationType = .none
                field.autocorrectionType = .no
            }
        }
        if let help = kind.help {
            ask.addAction(UIAlertAction(title: Say.scrobblerHelp(kind.id), style: .default) { [weak self] _ in
                UIApplication.shared.openURL(help)
                self?.add(kind)
            })
        }
        ask.addAction(UIAlertAction(title: kind.browser ? Say.scrobblerContinue(kind.id) : Say.add, style: .default) { [weak self] _ in
            let typed = ask.textFields?.map { $0.text ?? "" } ?? []
            let form: [String: Any] = ["kind": kind.id, "fields": Dictionary(uniqueKeysWithValues: zip(kind.fields, typed))]
            kind.browser ? self?.approve(kind, form) : self?.signIn(kind, form)
        })
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        present(ask, animated: true)
    }

    private func json(_ form: [String: Any]) -> String {
        (try? JSONSerialization.data(withJSONObject: form)).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
    }

    /// Asks for the token to allow on the service's page, opens the page in Safari, and waits for Done.
    private func approve(_ kind: Kind, _ form: [String: Any]) {
        let text = json(form)
        busy(true)
        DispatchQueue.global(qos: .userInitiated).async {
            var code: Int32 = NORI_LOGIN_OK
            var detail: UnsafeMutablePointer<CChar>?
            let got = text.withCString { f in withUnsafeMutablePointer(to: &detail) { nori_ios_scrobbler_approval(f, &code, $0) } }
            let extra = taken(detail)
            let approval = takenJSON(got) as? [String: String]
            DispatchQueue.main.async {
                self.busy(false)
                guard let token = approval?["token"], let page = approval?["page"].flatMap(URL.init(string:)) else {
                    return self.add(kind, failed: Say.failure(code, extra))
                }
                var approved = form
                approved["approved"] = token
                self.openScrobblerApproval(kind, approved, page)
            }
        }
    }

    private func openScrobblerApproval(_ kind: Kind, _ form: [String: Any], _ page: URL) {
        UIApplication.shared.open(page, options: [:]) { [weak self] opened in
            self?.showScrobblerApproval(kind, form, page, feedback: opened ? nil : Say.signInBrowserFailed)
        }
    }

    private func showScrobblerApproval(_ kind: Kind, _ form: [String: Any], _ page: URL, feedback: String?) {
        let message = [Say.scrobblerAllow(kind.id), feedback].compactMap { $0 }.joined(separator: "\n\n")
        let done = UIAlertController(title: Say.addScrobbler(kind.id), message: message, preferredStyle: .alert)
        done.view.tintColor = .black
        done.addAction(UIAlertAction(title: Say.openInBrowser, style: .default) { [weak self] _ in
            self?.openScrobblerApproval(kind, form, page)
        })
        done.addAction(UIAlertAction(title: Say.copyLink, style: .default) { [weak self] _ in
            UIPasteboard.general.string = page.absoluteString
            self?.showScrobblerApproval(kind, form, page, feedback: Say.linkCopied)
        })
        done.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        done.addAction(UIAlertAction(title: Say.done, style: .default) { [weak self] _ in self?.signIn(kind, form) })
        present(done, animated: true)
    }

    private func signIn(_ kind: Kind, _ form: [String: Any]) {
        let (id, text) = (profile, json(form))
        busy(true)
        DispatchQueue.global(qos: .userInitiated).async {
            var detail: UnsafeMutablePointer<CChar>?
            let code = dataDirectory().path.withCString { d in
                id.withCString { i in text.withCString { f in withUnsafeMutablePointer(to: &detail) { nori_ios_add_scrobbler(d, i, f, $0) } } }
            }
            let extra = taken(detail)
            DispatchQueue.main.async {
                self.busy(false)
                if code == NORI_LOGIN_OK {
                    self.load()
                } else {
                    self.add(kind, failed: Say.failure(code, extra))
                }
            }
        }
    }

    /// A spinner at the title's end while the network is asked.
    private func busy(_ on: Bool) {
        guard on else { return nameEnd = [] }
        let spinner = UIActivityIndicatorView(style: Theme.dark ? .white : .gray)
        spinner.startAnimating()
        nameEnd = [spinner]
    }
}

/// A VoiceOver action that runs `run` (iOS 12's actions take a target and a selector).
final class SpokenAction: UIAccessibilityCustomAction {
    private let run: () -> Void

    init(_ name: String, _ run: @escaping () -> Void) {
        self.run = run
        super.init(name: name, target: nil, selector: #selector(SpokenAction.fire))
        target = self
    }

    @objc private func fire() -> Bool {
        run()
        return true
    }
}
