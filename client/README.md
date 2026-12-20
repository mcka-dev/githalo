# GitHalo desktop client

GitHalo is a native Git client built with Rust and GPUI. This directory contains the Cargo package and executable, both named `githalo`. GitHalo runs the local Git CLI and uses its credentials, hooks, and signing configuration.

## Build and run

Use the stable Rust toolchain and a recent Git CLI. Some operations require Git commands and options such as `fetch --porcelain`, `show-ref --exists`, and `merge-file --object-id`.

On Windows x64, install the Visual Studio C++ desktop build tools and the Windows SDK. On macOS, install the Xcode Command Line Tools. For Linux desktop dependencies, see the [Ubuntu build action](../.github/actions/ubuntu-deb/action.yml).

Build or launch the desktop client from the repository root.

```sh
cargo run --manifest-path client/Cargo.toml --locked
cargo build --manifest-path client/Cargo.toml --release --locked
```

The first build downloads the pinned GPUI revision and the dependencies in `Cargo.lock`. With Cargo's default target directory, the Windows release binary is `client/target/release/githalo.exe`.

The Windows build finds `rc.exe` in the Windows SDK. If you need to select it explicitly, set `RC` to the full path of the SDK's `rc.exe`. To create the portable ZIP, run `.\client\windows\package.ps1` from Visual Studio Developer PowerShell. See the [package script](windows/package.ps1) for the installer options.

## Everyday workflows

Use the **+** menu in **Repos** to add an existing worktree, clone a repository, initialize a repository, or create a group. GitHalo can discover nested repositories and lets you choose which ones to track. Double-click a repository or its preview tab to keep the tab open across restarts. A lock next to the close button marks a pinned tab. You can still close it normally.

| View or command | What you can do |
| --- | --- |
| **Sync** | Choose **Remote → Synchronize** or **Synchronize** in the active repository's menu. Review the checked-out branch, tracked remote branch, and pull strategy before confirming. The arrow beside **Sync** saves the order. **Push, then Pull** (default) still pulls after a rejected push. Review the result and sync again to publish any new local commits. **Pull, then Push** publishes the result of a successful pull, including merges or rebases. Resolve conflicts before syncing again. |
| **Working Tree** | Review, stage, unstage, and discard changes by file or text hunk. Enable **View → Separate Working Tree and Index** for independently scrolling **Unstaged** and **Staged** lists. The selected list determines whether the diff compares Index to Working Tree or HEAD to Index. |
| **Log Graph** | Filter commit history by text, hash, `author:`, `branch:`, `after:`, or `before:`. Select commits and changed files to review their diffs. **Window → Open Log Window** opens the loaded history in a separate window. |
| **Compare** | Open a file comparison with **Query → Show Changes** or `F4` in the file and history shortcut profile. For supported working files, **Edit working file** opens the Index draft on the left and the Working Tree draft on the right. **Take Left Block** and **Take Right Block** transfer the selected change block to the opposite draft. Each draft has its own **Save** button. |
| **Index Editor** | Open **Local → Index Editor** for a supported tracked text file. Review HEAD, Index, and Working Tree side by side, copy selected text from either source into the Index draft, and save the staged version. |
| **Commit** | Choose files from **Staged Changes** (index versions) or **Local Changes** (working files). **Select from Log** reuses a message or inserts a commit ID. **More Options** includes sign-off, hook bypass for this commit and diff review. On Windows, use the book button for spelling suggestions or to add words to your dictionary. Choose installed English and Russian dictionaries under **Edit → Preferences → Workspace & Layout**. |
| **Amend last commit** | Check this box to reuse or edit the last commit message. Uncheck it to restore your previous draft if you have not edited the inserted message. GitHalo checks the current branch and HEAD before saving. By default, a commit reachable from a remote-tracking branch cannot be amended. **Edit → Preferences → Git → Allow amending published commits** overrides this protection. Rewriting published history can affect other contributors. |
| **Commit spelling on Windows** | **Preferences → Workspace & Layout** shows the availability of the English and Russian dictionaries. The book button offers corrections. **Ignore** skips a word for this draft. **Add** saves it in your local dictionary. Messages over 64 KiB can be checked manually. Spelling never blocks a commit. |
| **Clean Working Tree** | Use **Local → Clean Working Tree** to preview removal of untracked files. The dialog offers options for ignored files and untracked directories. Review the paths before confirming removal. |

On Windows, **SmartGit shortcuts** are enabled by default, including when migrating from the old `workflow_keys` setting. Under **Edit → Preferences → Shortcuts**, search by command, section or key combination. Turn off **SmartGit shortcuts** there to use Classic GitHalo. **Help → Keyboard Shortcuts** opens the same reference.

With SmartGit shortcuts enabled, `Ctrl+K` opens Commit and `Ctrl+L` opens Log for the current selection. In Changed Files, `Ctrl+T` stages, `Ctrl+Shift+T` unstages and `Ctrl+Alt+T` opens Index Editor. `Ctrl+-` opens the Remove from Index confirmation in the working file list and zooms out elsewhere. Use `Alt+PgDn` to pull and `Alt+PgUp` to push.

GitHalo starts in **Log Graph** by default. Choose **Open Working Tree at startup** in **Edit → Preferences → Workspace & Layout** to change the startup view.

GitHalo also includes project file search and editing, cross-repository commit search, linked worktree management, and Stash and Shelf views. Push previews show the source and destination branches before you send changes.

On Windows, **Ctrl+Insert** copies and **Shift+Insert** pastes in input fields and code editors. **Ctrl+C** and **Ctrl+V** still work.

### Submodules

Use **Remote → Submodule** to manage first-level submodules. You can also right-click a submodule in **Files** or **Working Tree**. Open a populated submodule as its own repository to commit and push changes there. Then stage and commit the updated link in the parent.

- **Initialize** sets up local configuration. For one submodule you can override the URL. **Initialize & Pull** also checks out the commit recorded in the parent index. **Include submodules** in Clone does this for the first level.
- **Synchronize** copies URLs from `.gitmodules` to local configuration. Select **Pull** to check out the recorded commits as well.
- **Reset** returns the working copy to the commit in the parent index. This can detach HEAD.
- **Add** clones a repository or registers an existing nested repository. Specify a relative destination, an optional branch and an optional different URL for `.gitmodules`.
- **Deactivate** marks an empty submodule inactive locally. **Initialize** enables it again.
- **Deinit** removes a clean working copy and local configuration. The parent still tracks the submodule. **Unregister** keeps the files and stages removal of the gitlink and the entry in `.gitmodules`.

Review and commit Add and Unregister changes yourself. Operations run sequentially. If Git reports an error, check the refreshed state before retrying. GitHalo does not force checkouts or deletion.

### Repository settings

Open **Repository → Repository Settings → Edit Repository Settings** or use **Alt+Enter** with SmartGit shortcuts enabled. The repository context menu targets the clicked repository. Check the path at the top of the dialog before saving.

GitHalo loads effective Git values. Save writes edits to the repository by default. **Remember as default** also writes changed values to the user Git configuration. Resetting a tab removes its local overrides and leaves user defaults intact.

- **User & Encoding** sets the Git author name and email. Text files use a Unicode byte order mark or valid UTF-8 first, then the selected fallback. Reopen files after changing this setting. The editor checks that the original encoding can represent your edits before writing.
- **Pull** sets the strategy for Pull and Sync. Pruning applies to a full Fetch. Submodule fetching and working directory updates are separate options. Initialization can download additional repositories after a successful pull of the checked-out branch.
- **Push** can ignore submodules, check that their commits are published, or push them on demand.
- **Signing** configures Git signing for commits and tags. Supply a key identifier or public key path. Set up the signing agent separately. A signed tag without a message uses the tag name.
- **Tag-Grouping** matches full tag refs with comma-separated Rust regular expressions. For example, `builds:refs/tags/build-(?<name>[0-9]+)` shows `build-123` as `123` under **builds**. The first matching group wins. Single patterns keep other matching tags outside folders. The graph combines adjacent tags from the same group on a commit. Click the group to see the individual tags.

GitHalo stores the fallback encoding, submodule update mode, and tag patterns in the `githalo` section of Git configuration.

### Git for Windows updates

Open **Preferences → Updates** and select **Check Now** in the Git for Windows section. GitHalo compares the default executable with the [latest stable release](https://github.com/git-for-windows/git/releases), including the Windows build number. Automatic checks run at startup and once a day while the app stays open. The **Automatically Check for Updates** setting controls both GitHalo and Git for Windows checks.

The update notification in the status bar also opens **Preferences → Updates**. Save any work in Git Bash first. Confirm **Update** to download and verify the official installer for the configured Git executable. GitHalo waits for Setup to finish and checks the installed version after successful setup. Canceling Setup makes **Update** available again. For bundled or portable copies, use the host application's updater or **Releases**. GitHalo does not launch updates for WSL or per-repository overrides.

### Author photos

GitHalo shows initials by default. To load photos, enable **Edit → Preferences → Workspace & Layout → Panels & Commit Log → Show author photos from Gravatar**. This applies immediately to the main and separate Log Graph windows, Journal, commit details and file history.

GitHalo uses the system `curl` to request photos over HTTPS. Gravatar receives a SHA-256 hash of the author's trimmed, lowercase email address and the requesting IP address. If no photo is available, GitHalo keeps the initials. Disabling the option cancels pending requests and clears the in-memory photo cache.

### Reviewing local changes in Log Graph

Select **Working Tree** at the top of the unfiltered graph to review local changes. Use **Up** and **Down** to move between that row and the first commit. The commit count, search box and **Details** controls stay in place as you switch rows.

Use **Details** to hide or show the selected row's files and preview. Dock the panel on the right or at the bottom. Narrow windows place it below the graph. Drag the divider above the diff to resize the preview for both local changes and commits.

### Using the separate Log Graph window

Open **Window → Open Log Window**. Press **F10** or click a menu heading, then move the pointer across headings to switch menus. Use the arrow keys to navigate, **Enter** to run a command, and **Esc** to dismiss the menu.

In the main graph or Journal, right-click a selection and choose **Log** to open it in a separate window. In the repository log, click a branch or tag to view its history. Use the checkboxes or **Ctrl+click** to combine histories. **All Branches** clears the filter. **Load earlier** expands the loaded history. **F5** refreshes this window and restores the selection by commit ID when possible.

- **Ctrl+click** a second commit to compare the lower revision with the upper revision in the separate window. In the main graph, select two commits and choose **Compare**.
- **Shift+click** or **Shift+Up/Down** selects a range of visible commits. **Ctrl+A** selects all filtered rows when the graph has focus.
- **Shift+F10** opens the selected commit's menu. **Ctrl+C** copies the selected hashes. Write operations open dialogs in the main window and require the same active worktree.

Use **Go To → Search Commit Log…** to filter the loaded commits by subject, author, or hash. **Edit → Copy Commit Hash** copies the selected commit ID. Select a changed file to use **File → Open Repository Version**, **File → Create Patch…**, or **View → Compare with Local**. **Ctrl+F** focuses the top search box. It first searches the displayed diff. If the diff has no matches, **Log** beside the counter means that the arrows now navigate matching commit subjects, authors, or hashes in the filtered, loaded history. The lower field filters commits independently.

In Log Graph, Compare, and Index Editor, use **Aa** to match case or enter `:42` to jump to line 42. The counter shows the current match and total. **0/3** means there are three results and none is selected. Use the up and down buttons, **Shift+Enter** and **Enter** in the search box, or **Shift+F3** and **F3** to cycle through results. In editing mode the search follows the active pane.

### Selecting multiple changed files

Press **Ctrl+F** in the list to filter by relative path. Use the state picker to narrow the results further. **Ctrl+A** selects matching files in the active list, even inside collapsed folders. Filtering leaves the index intact, so **Commit → Staged Changes** still includes hidden staged files. Click the **Journal** heading to collapse or expand the history panel.

In **Working Tree → Changed files**, click a folder name to select every changed file inside it, including files in collapsed subfolders. Click the arrow to expand or collapse a folder without changing the selection. Folder counts show how many files are selected out of the total. For a flat list, open **Commit view options** (the eye icon) and turn off **Group by Directory**.

Use **Ctrl+click** to combine files and folders. Ctrl+click a partially selected folder to select the rest, or a fully selected folder to remove it from the selection. **Shift+click** and **Shift+Up/Down** select a range. **Ctrl+Shift+click** adds a range. **Ctrl+A** selects every file in the active list, including collapsed folders. In **By stage** mode, **Unstaged** and **Staged** have separate lists. **Esc** returns to the file shown in the diff.

Right-click a selected file or folder or press **Shift+F10** for group actions. **Stage** and **Unstage** apply to eligible files in the selection. **Ctrl+C** copies relative paths, one per line. **Commit → Selected Files** uses the index version for staged rows and the full working copy for unstaged rows. In the combined list, a file with both kinds of changes uses the working copy. Selecting rows leaves commit checkboxes unchanged.

### Measuring Stage and Commit

Open **Edit → Preferences → Diagnostics**. Click **Clear**, perform an operation and return to the panel. **Refresh** updates the table. The recorder starts with each session. Turn off **Record timings** to pause it. GitHalo keeps counts and durations in memory without recording file names, command arguments or commit messages.

**Stage / Unstage to list** and **Commit to list** measure the time from queuing a write until the refreshed file list reaches the workspace. **Build main view** measures construction of the main view before GPU presentation. **Peak** is the longest recorded duration. Some work runs in parallel, and parent operations include the commands they start, so adding the rows together overstates elapsed time.

### Working with a local branch

In **Branches and tags**, click a branch once to select it and show **Log Graph** without switching the working branch. Depending on your branch view settings, GitHalo filters the graph by branch or jumps to the branch tip. Double-click a local branch to check it out. Double-click a remote branch to open the tracking branch dialog.

**Ctrl+click** branches and tags to combine their histories in the graph. Shared commits appear once. Branch actions apply to the selected row. In a separate Log window, select a merge parent to see the file list and diff relative to that parent.

Right-click a local branch in **Branches and tags** or select it and press **Shift+F10**. With workflow shortcuts enabled, **Alt+Page Up** previews a push of that branch. **Push To…** (**Alt+Shift+Page Up**) lets you choose a destination such as `origin/review/topic` without changing the branch's upstream.

- **Set Tracked Branch…** and **Stop Tracking…** change the upstream of the selected branch.
- **Fast-Forward Merge** updates an inactive branch to its fetched upstream without checking it out. It requires a branch that is strictly behind and free in all worktrees.
- **Format Patch** exports the selected branch's tip as a single email patch. Choose a new filename.
- **Reset…** (**Ctrl+R**) asks you to confirm a hard reset of the **current branch** to the selected tip. This discards tracked working changes. **Reset Advanced…** (**Ctrl+Shift+R**) offers Soft, Mixed, Hard and Keep.

### Undoing the last commit

Choose **Local → Undo Last Commit…** or press **Ctrl+Alt+R**. Review the current branch, the commit to undo and the new HEAD, then choose **Undo Commit**. The command uses the current HEAD even if you selected an older commit in the log. A merge returns to its first parent.

GitHalo preserves the index and working files. The undone changes appear in **Staged** alongside any changes already in the index. Unstaged edits and untracked files stay on disk. If a local remote-tracking branch contains the commit, GitHalo asks for an extra confirmation. Undo never pushes to the remote.

### Shallow history

When a selected commit's parent is outside the downloaded history, **More history is needed** appears in the changed-files panel. Use **Copy fetch command** or run the following in the affected repository. Then select **Retry** to load the commit's changes.

```sh
git fetch --deepen=1
```

## Local data and interface language

On Windows, the ZIP and installer built by `windows/package.ps1` use `%LOCALAPPDATA%\GitHalo-mcka-dev\workspace.sqlite3`. Regular source builds keep `%LOCALAPPDATA%\githalo\workspace.sqlite3`. Preferences are stored in `preferences.ini` beside the database. Set `GITHALO_DB` to a database path in a separate directory to use an isolated workspace and preferences during development. The client interface uses the [English message catalog](locales/en-US.ftl).

## Development checks

Run the checks from the `client` directory.

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --no-default-features
```

The last command runs the data layer and its integration tests without GPUI. Git tests use [offline fixtures](src/git/fixtures/README.md) and temporary repositories. See [CI](../.github/workflows/ci.yml) for platform build and test commands and the [interactive performance checklist](../docs/interaction-performance.md) for navigation changes.

## Source map

- [Desktop entry point](src/main.rs), [workspace layout](src/ui/workflow.rs), and [commands](src/ui/commands.rs)
- [Working Tree](src/ui/daily.rs), [Commit dialog](src/ui/commit_dialog.rs), [Compare and Log windows](src/ui/detached.rs), and [Index Editor](src/ui/index_editor.rs)
- [Git commands](src/git.rs), [history and diffs](src/history.rs), and [staging and commit operations](src/staging.rs)
- [Workspace state](src/workspace.rs) and [repository registry](src/registry.rs)

## License and attribution

This GitHalo fork uses public SmartGit documentation as a reference for some workflows. GitHalo implements them in Rust and GPUI. The fork is independent of syntevo GmbH.

See the [Apache 2.0 license](../LICENSE) and [third-party notices](../NOTICE).
