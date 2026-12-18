//! Discovery runs on folders built here from the fonts the repository owns and attributes
//! (`assets/fonts/`: Inter, JetBrains Mono, Dancing Script), with broken files beside them. No
//! font file is added to the repository.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::*;

/// A scratch folder, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("pidf-font-scan-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch folder");
        Self(dir)
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let dir = self.0.join(rel);
        std::fs::create_dir_all(&dir).expect("folder");
        dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn owned(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts").join(name)).expect("a font the repository ships")
}

fn put(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write");
    path
}

fn names(scan: &Scan) -> Vec<&str> {
    scan.families.iter().map(|f| f.name.as_str()).collect()
}

const SMALL: Limits = Limits { max_files: 20_000, budget: Duration::from_secs(30), max_bytes: 2 << 20, max_faces: 16, max_depth: 16 };

/// The right families, once each and sorted, from nested folders; a truncated file, a garbage
/// file named .ttf, a file over the size cap, a non-font file, a folder that links back to its
/// parent and a link to a font outside the font folders are all left out, without a panic.
#[test]
fn families_are_found_once_each_sorted_and_bad_files_are_left_out() {
    let root = Scratch::new("found");
    let a = root.dir("a");
    let b = root.dir("b/nested");
    put(&a, "Inter-Regular.ttf", &owned("Inter-Regular.ttf"));
    put(&a, "Inter-Medium.ttf", &owned("Inter-Medium.ttf"));
    put(&a, "Inter-SemiBold.ttf", &owned("Inter-SemiBold.ttf"));
    put(&b, "JetBrainsMono-Regular.TTF", &owned("JetBrainsMono-Regular.ttf"));
    put(&root.0, "dancing.otf", &owned("DancingScript.ttf"));
    // The same file again, in another folder: one family still.
    put(&b, "Inter copy.ttf", &owned("Inter-Regular.ttf"));
    // Broken and unwanted files.
    let inter = owned("Inter-Regular.ttf");
    put(&a, "truncated.ttf", inter.get(..2000).expect("a prefix"));
    put(&a, "garbage.ttf", b"this is not a font file at all, just text with a .ttf name");
    put(&a, "readme.txt", &inter);
    let big = std::fs::File::create(a.join("big.ttf")).expect("big file");
    big.set_len(SMALL.max_bytes + 1).expect("over the cap");
    put(&a, "empty.ttc", b"");
    put(&a, "collection.ttc", b"ttcf\x00\x01\x00\x00\xff\xff\xff\xff");
    let outside = Scratch::new("outside");
    let elsewhere = put(&outside.0, "Elsewhere.ttf", &owned("JetBrainsMono-Regular.ttf"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&root.0, b.join("loop")).expect("a link back up");
        std::os::unix::fs::symlink(&elsewhere, a.join("linked-out.ttf")).expect("a link out");
        std::os::unix::fs::symlink(a.join("Inter-Regular.ttf"), b.join("linked-in.ttf")).expect("a link inside");
    }
    let _ = &elsewhere;

    let scan = scan(std::slice::from_ref(&root.0), &SMALL);
    assert_eq!(names(&scan), ["Dancing Script", "Inter", "JetBrains Mono"]);
    assert!(!scan.incomplete, "nothing was cut short");
    let paths: Vec<String> = scan.families.iter().flat_map(|f| f.faces.iter()).map(|f| f.path.to_string_lossy().into_owned()).collect();
    for bad in ["truncated", "garbage", "readme", "big", "empty", "collection", "Elsewhere", "linked-out"] {
        assert!(!paths.iter().any(|p| p.contains(bad)), "{bad} is not offered: {paths:?}");
    }
    let inter = scan.family("inter").expect("Inter, case ignored");
    let weights: Vec<u16> = inter.faces.iter().map(|f| f.weight).collect();
    assert!(weights.contains(&400) && weights.contains(&500) && weights.contains(&600), "{weights:?}");
    let [regular, medium, semibold] = inter.ui_faces().expect("faces for the interface");
    assert_eq!((regular.weight, medium.weight, semibold.weight), (400, 500, 600));
}

/// The per-file limits: the file count, the time budget and the depth.
#[test]
fn the_limits_end_the_scan_early_and_say_so() {
    let root = Scratch::new("limits");
    let deep = root.dir("1/2/3");
    put(&root.0, "Inter-Regular.ttf", &owned("Inter-Regular.ttf"));
    put(&root.0, "JetBrainsMono-Regular.ttf", &owned("JetBrainsMono-Regular.ttf"));
    put(&deep, "DancingScript.ttf", &owned("DancingScript.ttf"));
    let dirs = [root.0.clone()];

    let one = scan(&dirs, &Limits { max_files: 1, ..SMALL });
    assert!(one.incomplete && one.files == 1, "{one:?}");
    let none = scan(&dirs, &Limits { budget: Duration::ZERO, ..SMALL });
    assert!(none.incomplete && none.families.is_empty());
    let shallow = scan(&dirs, &Limits { max_depth: 2, ..SMALL });
    assert_eq!(names(&shallow), ["Inter", "JetBrains Mono"], "three folders down is past the depth limit");
    assert_eq!(names(&scan(&dirs, &SMALL)), ["Dancing Script", "Inter", "JetBrains Mono"]);
    // A folder that isn't there, and no folders at all.
    assert!(scan(&[root.0.join("missing")], &SMALL).families.is_empty());
    assert!(scan(&[], &SMALL).families.is_empty());
}

/// The folders each system keeps its fonts in, as data.
#[test]
fn each_systems_font_folders() {
    assert_eq!(
        macos_dirs(Some(Path::new("/Users/ada"))),
        ["/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "/Library/Fonts", "/Users/ada/Library/Fonts"].map(PathBuf::from)
    );
    assert_eq!(macos_dirs(None).len(), 3);
    let windows = windows_dirs(Some(std::ffi::OsStr::new("D:/Win")), Some(std::ffi::OsStr::new("C:/Users/ada/AppData/Local")));
    assert_eq!(
        windows,
        [PathBuf::from("D:/Win").join("Fonts"), PathBuf::from("C:/Users/ada/AppData/Local").join("Microsoft").join("Windows").join("Fonts")]
    );
    assert_eq!(windows_dirs(None, None), [PathBuf::from(r"C:\Windows").join("Fonts")]);
    let configured = vec![PathBuf::from("/nix/store/x-fonts/share/fonts")];
    assert_eq!(unix_dirs(configured.clone(), Some(Path::new("/home/ada"))), configured);
    assert_eq!(
        unix_dirs(Vec::new(), Some(Path::new("/home/ada"))),
        ["/usr/share/fonts", "/usr/local/share/fonts", "/home/ada/.local/share/fonts", "/home/ada/.fonts"].map(PathBuf::from)
    );
}

/// Loading a family reads its regular, medium and semibold files, once each, and checks them;
/// a face whose file has turned bad or too big since the scan is refused with a reason.
#[test]
fn loading_reads_and_checks_the_three_faces() {
    let root = Scratch::new("load");
    put(&root.0, "Inter-Regular.ttf", &owned("Inter-Regular.ttf"));
    put(&root.0, "Inter-Medium.ttf", &owned("Inter-Medium.ttf"));
    put(&root.0, "Inter-SemiBold.ttf", &owned("Inter-SemiBold.ttf"));
    put(&root.0, "JetBrainsMono-Regular.ttf", &owned("JetBrainsMono-Regular.ttf"));
    let found = scan(std::slice::from_ref(&root.0), &SMALL);
    let inter = found.family("Inter").expect("Inter");
    let [a, b, c] = load(inter.ui_faces().expect("faces"), SMALL.max_bytes).expect("Inter loads");
    assert!(!Arc::ptr_eq(&a, &b) && !Arc::ptr_eq(&b, &c), "three faces, three files");
    // One face serves all three weights: one file read.
    let mono = found.family("JetBrains Mono").expect("JetBrains Mono");
    let [x, y, z] = load(mono.ui_faces().expect("faces"), SMALL.max_bytes).expect("loads");
    assert!(Arc::ptr_eq(&x, &y) && Arc::ptr_eq(&y, &z));
    // Changed since the scan.
    let face = mono.faces.first().expect("a face").clone();
    std::fs::write(&face.path, b"broken now").expect("overwrite");
    assert!(load([&face, &face, &face], SMALL.max_bytes).is_err());
    assert!(load([&face, &face, &face], 4).is_err(), "over the cap");
}

/// The scan says which thread it ran on, so the app's tests can check it never ran on the window's.
#[test]
fn the_scan_records_the_thread_it_ran_on() {
    let here = std::thread::current().name().map(str::to_owned);
    let ran = std::thread::Builder::new().name("pidf-fonts".into()).spawn(|| scan(&[], &SMALL)).expect("thread").join().expect("scan");
    assert_eq!(ran.thread.as_deref(), Some("pidf-fonts"));
    assert_ne!(ran.thread, here);
}
