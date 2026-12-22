use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use oc_steam::{scan, Listing, ScanError, STATE_FULLY_INSTALLED, STATE_UPDATE_REQUIRED};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "oc-steam-test-{tag}-{}-{id}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn manifest(
    appid: u32,
    name: &str,
    installdir: &str,
    build_id: u64,
    size: u64,
    state: u64,
) -> String {
    format!(
        r#""AppState"
{{
	"appid"		"{appid}"
	"name"		"{name}"
	"installdir"		"{installdir}"
	"buildid"		"{build_id}"
	"SizeOnDisk"		"{size}"
	"StateFlags"		"{state}"
}}
"#
    )
}

fn libraryfolders(paths: &[&Path]) -> String {
    let mut s = String::from("\"libraryfolders\"\n{\n");
    for (i, path) in paths.iter().enumerate() {
        s.push_str(&format!(
            "\t\"{i}\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n",
            path.display()
        ));
    }
    s.push_str("}\n");
    s
}

#[test]
fn lists_games_and_tools_apart_and_warns_about_absent_folder() {
    let tmp = TempDir::new("basic");
    let root = tmp.join("root");
    let root_sa = root.join("steamapps");
    let lib2 = tmp.join("lib2");
    let lib2_sa = lib2.join("steamapps");
    let missing = tmp.join("unplugged");

    write(
        &root_sa.join("libraryfolders.vdf"),
        &libraryfolders(&[&root, &lib2, &missing]),
    );
    write(
        &root_sa.join("appmanifest_100.acf"),
        &manifest(
            100,
            "Zeta Game",
            "ZetaGame",
            11,
            1000,
            STATE_FULLY_INSTALLED,
        ),
    );
    write(
        &root_sa.join("appmanifest_300.acf"),
        &manifest(300, "Proton 11.0", "Proton 11.0", 22, 3000, 4),
    );
    write(
        &root_sa.join("common/Proton 11.0/toolmanifest.vdf"),
        "\"ToolManifest\" {}\n",
    );
    write(
        &root_sa.join("appmanifest_228980.acf"),
        &manifest(
            228980,
            "Steamworks Common Redistributables",
            "Steamworks Shared",
            33,
            4000,
            4,
        ),
    );
    write(
        &root_sa.join("appmanifest_400.acf"),
        &manifest(400, "Proton 9.0", "ProtonNamedGame", 44, 5000, 4),
    );
    write(
        &lib2_sa.join("appmanifest_150.acf"),
        &manifest(
            150,
            "Alpha Game",
            "Alpha",
            5,
            50,
            STATE_FULLY_INSTALLED | STATE_UPDATE_REQUIRED,
        ),
    );
    write(
        &lib2_sa.join("appmanifest_250.acf"),
        &manifest(250, "Alpha Game", "AlphaTwo", 6, 60, STATE_UPDATE_REQUIRED),
    );

    let listing = scan(&root).unwrap();

    assert_eq!(listing.warnings.len(), 1, "{:?}", listing.warnings);
    assert_eq!(listing.warnings[0].path, missing);
    assert!(listing.warnings[0].message.contains("library folder"));

    let games: Vec<(u32, &str)> = listing
        .games
        .iter()
        .map(|g| (g.appid, g.name.as_str()))
        .collect();
    assert_eq!(
        games,
        vec![
            (150, "Alpha Game"),
            (250, "Alpha Game"),
            (400, "Proton 9.0"),
            (100, "Zeta Game"),
        ]
    );

    let tools: Vec<(u32, &str, &str)> = listing
        .tools
        .iter()
        .map(|t| (t.appid, t.name.as_str(), t.installdir.as_str()))
        .collect();
    assert_eq!(
        tools,
        vec![
            (300, "Proton 11.0", "Proton 11.0"),
            (
                228980,
                "Steamworks Common Redistributables",
                "Steamworks Shared"
            ),
        ]
    );

    let alpha = listing.games.iter().find(|g| g.appid == 150).unwrap();
    assert_eq!(alpha.installdir, "Alpha");
    assert_eq!(alpha.build_id, 5);
    assert_eq!(alpha.size_on_disk, 50);
    assert_eq!(alpha.state_flags, 6);
    assert!(alpha.fully_installed);
    assert_eq!(alpha.library, lib2_sa);
    assert_eq!(alpha.install_dir(), lib2_sa.join("common/Alpha"));

    let failed_update = listing.games.iter().find(|g| g.appid == 250).unwrap();
    assert!(!failed_update.fully_installed);
    assert_eq!(failed_update.state_flags, STATE_UPDATE_REQUIRED);

    let proton = listing.tools.iter().find(|t| t.appid == 300).unwrap();
    assert_eq!(proton.build_id, 22);
    assert_eq!(proton.size_on_disk, 3000);
    assert!(proton.fully_installed);
    assert_eq!(proton.install_dir(), root_sa.join("common/Proton 11.0"));
}

#[test]
fn deduplicates_appid_across_libraries_and_keeps_deterministic_order() {
    let tmp = TempDir::new("dedupe");
    let root = tmp.join("root");
    let root_sa = root.join("steamapps");
    let lib2 = tmp.join("lib2");
    let lib2_sa = lib2.join("steamapps");

    write(
        &root_sa.join("libraryfolders.vdf"),
        &libraryfolders(&[&root, &lib2]),
    );
    write(
        &root_sa.join("appmanifest_100.acf"),
        &manifest(100, "Shared", "SharedDir", 1, 100, 4),
    );
    write(
        &lib2_sa.join("appmanifest_100.acf"),
        &manifest(100, "Shared Duplicate", "SharedDir2", 99, 999, 4),
    );
    write(
        &root_sa.join("appmanifest_200.acf"),
        &manifest(200, "Tie", "TieTwo", 2, 200, 4),
    );
    write(
        &lib2_sa.join("appmanifest_150.acf"),
        &manifest(150, "Tie", "TieOne", 3, 300, 4),
    );

    let listing = scan(&root).unwrap();
    assert!(listing.warnings.is_empty(), "{:?}", listing.warnings);
    let ids: Vec<u32> = listing.games.iter().map(|g| g.appid).collect();
    assert_eq!(ids, vec![100, 150, 200]);
    let shared = &listing.games[0];
    assert_eq!(shared.name, "Shared");
    assert_eq!(shared.build_id, 1);
}

#[test]
fn corrupt_manifest_is_a_warning_and_other_games_remain() {
    let tmp = TempDir::new("corrupt");
    let root = tmp.join("root");
    let root_sa = root.join("steamapps");

    write(
        &root_sa.join("libraryfolders.vdf"),
        &libraryfolders(&[&root]),
    );
    write(
        &root_sa.join("appmanifest_100.acf"),
        &manifest(100, "Good", "GoodDir", 1, 100, 4),
    );
    write(
        &root_sa.join("appmanifest_200.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\"200\"\n\t\"name\"\t\"Broken\"\n",
    );
    write(
        &root_sa.join("appmanifest_300.acf"),
        &manifest(300, "ParentTraversal", "../Evil", 3, 300, 4),
    );
    write(
        &root_sa.join("appmanifest_400.acf"),
        &manifest(400, "Slash", "Foo/Bar", 4, 400, 4),
    );
    write(
        &root_sa.join("appmanifest_500.acf"),
        &manifest(500, "Backslash", "Foo\\\\Bar", 5, 500, 4),
    );
    write(
        &root_sa.join("appmanifest_600.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\"600\"\n\t\"name\"\t\"NoInstallDir\"\n\t\"buildid\"\t\"6\"\n\t\"SizeOnDisk\"\t\"600\"\n\t\"StateFlags\"\t\"4\"\n}\n",
    );
    write(
        &root_sa.join("appmanifest_700.acf"),
        &manifest(700, "Survivor", "SurvivorDir", 7, 700, 4),
    );

    let listing = scan(&root).unwrap();
    let names: Vec<&str> = listing.games.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, vec!["Good", "Survivor"]);

    let warn = |appid: u32| {
        listing
            .warnings
            .iter()
            .find(|w| w.path == root_sa.join(format!("appmanifest_{appid}.acf")))
            .unwrap_or_else(|| panic!("missing warning for {appid}: {:?}", listing.warnings))
    };
    assert!(warn(200).message.contains("VDF"), "{}", warn(200).message);
    assert!(warn(300).message.contains("installdir"));
    assert!(warn(400).message.contains("installdir"));
    assert!(warn(500).message.contains("installdir"));
    assert!(warn(600).message.contains("installdir"));
    assert_eq!(listing.warnings.len(), 5, "{:?}", listing.warnings);
    assert!(warn(300).to_string().contains("appmanifest_300.acf"));
}

#[test]
fn corrupt_or_missing_libraryfolders_warns_but_keeps_root_games() {
    let tmp = TempDir::new("lf");
    let root = tmp.join("root");
    let root_sa = root.join("steamapps");

    write(
        &root_sa.join("libraryfolders.vdf"),
        "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"unterminated\n",
    );
    write(
        &root_sa.join("appmanifest_100.acf"),
        &manifest(100, "Good", "GoodDir", 1, 100, 4),
    );

    let listing = scan(&root).unwrap();
    assert_eq!(listing.games.len(), 1);
    assert_eq!(listing.warnings.len(), 1);
    assert_eq!(listing.warnings[0].path, root_sa.join("libraryfolders.vdf"));
    assert!(listing.warnings[0].message.contains("VDF"));

    let tmp2 = TempDir::new("lf-missing");
    let root2 = tmp2.join("root");
    let root2_sa = root2.join("steamapps");
    write(
        &root2_sa.join("appmanifest_100.acf"),
        &manifest(100, "Good", "GoodDir", 1, 100, 4),
    );
    let listing = scan(&root2).unwrap();
    assert_eq!(listing.games.len(), 1);
    assert_eq!(listing.warnings.len(), 1);
    assert_eq!(
        listing.warnings[0].path,
        root2_sa.join("libraryfolders.vdf")
    );
    assert!(listing.warnings[0].message.contains("not found"));
}

#[test]
fn single_library_directory_is_scanned_without_following_host_paths() {
    let tmp = TempDir::new("direct");
    let library = tmp.join("library");
    write(
        &library.join("libraryfolders.vdf"),
        &libraryfolders(&[&tmp.join("host-path-that-does-not-exist")]),
    );
    write(
        &library.join("appmanifest_100.acf"),
        &manifest(100, "Direct Game", "DirectDir", 10, 1000, 4),
    );
    write(
        &library.join("appmanifest_200.acf"),
        &manifest(
            200,
            "Steam Linux Runtime 4.0",
            "SteamLinuxRuntime_4",
            20,
            2000,
            4,
        ),
    );
    write(
        &library.join("common/SteamLinuxRuntime_4/toolmanifest.vdf"),
        "\"ToolManifest\" {}\n",
    );

    let listing = scan(&library).unwrap();
    assert!(listing.warnings.is_empty(), "{:?}", listing.warnings);
    assert_eq!(listing.games.len(), 1);
    assert_eq!(listing.games[0].name, "Direct Game");
    assert_eq!(listing.games[0].library, library);
    assert_eq!(
        listing.games[0].install_dir(),
        library.join("common/DirectDir")
    );
    assert_eq!(listing.tools.len(), 1);
    assert_eq!(listing.tools[0].installdir, "SteamLinuxRuntime_4");
}

#[test]
fn accepts_unquoted_tokens_comments_and_case_insensitive_manifest_keys() {
    let tmp = TempDir::new("unquoted");
    let library = tmp.join("library");
    write(
        &library.join("appmanifest_77.acf"),
        "// synthetic manifest\n\
AppState\n\
{\n\
\tappid 77\n\
\tname \"Unquoted App\"\n\
\tinstalldir UnquotedDir\n\
\tbuildid 8\n\
\tsizeondisk 90\n\
\tstateflags 4\n\
}\n",
    );

    let listing = scan(&library).unwrap();
    assert!(listing.warnings.is_empty(), "{:?}", listing.warnings);
    assert_eq!(listing.games.len(), 1);
    let game = &listing.games[0];
    assert_eq!(game.appid, 77);
    assert_eq!(game.name, "Unquoted App");
    assert_eq!(game.installdir, "UnquotedDir");
    assert_eq!(game.build_id, 8);
    assert_eq!(game.size_on_disk, 90);
    assert!(game.fully_installed);
}

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    rel: PathBuf,
    is_dir: bool,
    len: u64,
    bytes: Vec<u8>,
    modified: Option<SystemTime>,
}

fn snapshot_tree(base: &Path) -> Vec<Entry> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<Entry>) {
        let mut children: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let path = child.path();
            let rel = path.strip_prefix(base).unwrap().to_path_buf();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                out.push(Entry {
                    rel: rel.clone(),
                    is_dir: true,
                    len: 0,
                    bytes: Vec::new(),
                    modified: meta.modified().ok(),
                });
                walk(base, &path, out);
            } else {
                out.push(Entry {
                    rel,
                    is_dir: false,
                    len: meta.len(),
                    bytes: fs::read(&path).unwrap(),
                    modified: meta.modified().ok(),
                });
            }
        }
    }

    let mut out = Vec::new();
    walk(base, base, &mut out);
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

#[test]
fn listing_is_read_only_and_leaves_fixture_tree_unchanged() {
    let tmp = TempDir::new("readonly");
    let root = tmp.join("root");
    let root_sa = root.join("steamapps");
    let lib2 = tmp.join("lib2");
    let lib2_sa = lib2.join("steamapps");
    let missing = tmp.join("unplugged");

    write(
        &root_sa.join("libraryfolders.vdf"),
        &libraryfolders(&[&root, &lib2, &missing]),
    );
    write(
        &root_sa.join("appmanifest_100.acf"),
        &manifest(100, "ReadOnly Game", "ReadOnlyGame", 1, 100, 4),
    );
    write(&root_sa.join("common/ReadOnlyGame/game.bin"), "game data");
    write(
        &root_sa.join("appmanifest_200.acf"),
        &manifest(200, "Proton 11.0", "Proton 11.0", 2, 200, 4),
    );
    write(
        &root_sa.join("common/Proton 11.0/toolmanifest.vdf"),
        "\"ToolManifest\" {}\n",
    );
    write(
        &lib2_sa.join("appmanifest_300.acf"),
        &manifest(300, "Second Library", "SecondLibrary", 3, 300, 4),
    );
    write(&root_sa.join("appmanifest_400.acf"), "\"AppState\" {\n");

    let before = snapshot_tree(&root);
    let listing = scan(&root).unwrap();
    let after = snapshot_tree(&root);

    assert!(!listing.games.is_empty());
    assert!(!listing.tools.is_empty());
    assert_eq!(before, after);
}

fn relative_path_between(base: &Path, target: &Path) -> PathBuf {
    let base = base.canonicalize().unwrap();
    let target = target.canonicalize().unwrap();
    let base_components: Vec<_> = base.components().collect();
    let target_components: Vec<_> = target.components().collect();
    let common = base_components
        .iter()
        .zip(&target_components)
        .take_while(|(a, b)| a == b)
        .count();
    let mut rel = PathBuf::new();
    for _ in common..base_components.len() {
        rel.push("..");
    }
    for component in &target_components[common..] {
        rel.push(component.as_os_str());
    }
    if rel.as_os_str().is_empty() {
        rel.push(".");
    }
    rel
}

#[test]
fn relative_library_path_is_a_warning_and_not_scanned() {
    let tmp = TempDir::new("relative-path");
    let root = tmp.join("root");
    let root_sa = root.join("steamapps");
    let relative_library = tmp.join("relative-lib");
    let relative_sa = relative_library.join("steamapps");

    write(
        &root_sa.join("appmanifest_100.acf"),
        &manifest(100, "Root Game", "RootGame", 1, 100, 4),
    );
    write(
        &relative_sa.join("appmanifest_500.acf"),
        &manifest(500, "Relative Game", "RelativeGame", 5, 500, 4),
    );
    let cwd = std::env::current_dir().unwrap();
    let relative = relative_path_between(&cwd, &relative_library);
    let relative_text = relative.to_str().unwrap();
    write(
        &root_sa.join("libraryfolders.vdf"),
        &format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{relative_text}\"\n\t}}\n}}\n"
        ),
    );

    let listing = scan(&root).unwrap();
    let ids: Vec<u32> = listing.games.iter().map(|g| g.appid).collect();
    assert_eq!(ids, vec![100], "{:?}", listing.warnings);
    assert_eq!(listing.warnings.len(), 1, "{:?}", listing.warnings);
    assert_eq!(listing.warnings[0].path, root_sa.join("libraryfolders.vdf"));
    assert!(
        listing.warnings[0].message.contains("not absolute"),
        "{}",
        listing.warnings[0].message
    );
}

#[test]
fn fully_installed_copy_wins_over_incomplete_duplicate() {
    let tmp = TempDir::new("fully-installed-wins");
    let root = tmp.join("root");
    let root_sa = root.join("steamapps");
    let lib2 = tmp.join("lib2");
    let lib2_sa = lib2.join("steamapps");

    write(
        &root_sa.join("libraryfolders.vdf"),
        &libraryfolders(&[&root, &lib2]),
    );
    write(
        &root_sa.join("appmanifest_100.acf"),
        &manifest(100, "Incomplete First", "IncompleteFirst", 1, 100, 0),
    );
    write(
        &lib2_sa.join("appmanifest_100.acf"),
        &manifest(100, "Fully Installed Second", "FullySecond", 2, 200, 4),
    );
    write(
        &root_sa.join("appmanifest_200.acf"),
        &manifest(200, "Incomplete A", "IncompleteA", 3, 300, 0),
    );
    write(
        &lib2_sa.join("appmanifest_200.acf"),
        &manifest(200, "Incomplete B", "IncompleteB", 4, 400, 0),
    );
    write(
        &root_sa.join("appmanifest_300.acf"),
        &manifest(300, "Fully Installed First", "FullyFirst", 5, 500, 4),
    );
    write(
        &lib2_sa.join("appmanifest_300.acf"),
        &manifest(300, "Incomplete Third", "IncompleteThird", 6, 600, 0),
    );

    let listing = scan(&root).unwrap();
    assert!(listing.warnings.is_empty(), "{:?}", listing.warnings);
    let by_id = |appid: u32| {
        listing
            .games
            .iter()
            .find(|g| g.appid == appid)
            .unwrap_or_else(|| panic!("missing app {appid}"))
    };

    let first = by_id(100);
    assert_eq!(first.name, "Fully Installed Second");
    assert_eq!(first.build_id, 2);
    assert_eq!(first.library, lib2_sa);
    assert!(first.fully_installed);

    let second = by_id(200);
    assert_eq!(second.name, "Incomplete A");
    assert_eq!(second.build_id, 3);
    assert_eq!(second.library, root_sa);
    assert!(!second.fully_installed);

    let third = by_id(300);
    assert_eq!(third.name, "Fully Installed First");
    assert_eq!(third.build_id, 5);
    assert_eq!(third.library, root_sa);
    assert!(third.fully_installed);
}

#[test]
fn unreadable_manifest_bytes_become_a_single_warning() {
    let tmp = TempDir::new("non-utf8");
    let root = tmp.join("root");
    let root_sa = root.join("steamapps");

    write(
        &root_sa.join("libraryfolders.vdf"),
        &libraryfolders(&[&root]),
    );
    write(
        &root_sa.join("appmanifest_100.acf"),
        &manifest(100, "Good", "GoodDir", 1, 100, 4),
    );
    write(
        &root_sa.join("appmanifest_200.acf"),
        &manifest(200, "Broken Encoding", "BrokenDir", 2, 200, 4),
    );
    fs::write(
        root_sa.join("appmanifest_200.acf"),
        [0xff, 0xfe, 0x00, 0x01],
    )
    .unwrap();

    let listing = scan(&root).unwrap();
    assert_eq!(listing.games.len(), 1);
    assert_eq!(listing.games[0].appid, 100);
    assert_eq!(listing.warnings.len(), 1, "{:?}", listing.warnings);
    assert_eq!(
        listing.warnings[0].path,
        root_sa.join("appmanifest_200.acf")
    );
    assert!(
        listing.warnings[0].message.contains("cannot read manifest"),
        "{}",
        listing.warnings[0].message
    );
}

#[test]
fn scan_errors_for_missing_path_and_file_and_empty_directory_is_empty() {
    let tmp = TempDir::new("errors");
    let missing = tmp.join("does-not-exist");
    match scan(&missing) {
        Err(err) => {
            assert!(matches!(err, ScanError::Io { .. }));
            assert!(err.to_string().contains("does-not-exist"));
        }
        Ok(_) => panic!("expected error for missing path"),
    }

    let file = tmp.join("file.txt");
    write(&file, "not a directory");
    match scan(&file) {
        Err(err) => {
            assert!(matches!(err, ScanError::NotDirectory(_)));
            assert!(err.to_string().contains("not a directory"));
        }
        Ok(_) => panic!("expected error for regular file"),
    }

    let empty = tmp.join("empty");
    fs::create_dir_all(&empty).unwrap();
    assert_eq!(scan(&empty).unwrap(), Listing::default());
}
