use std::path::PathBuf;

use crate::cli::tests::cli;
use crate::repair::testing::{classic, stream};

/// A folder of its own for a test, gone after it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("proof-pdf-dieline-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }

    /// The files in it.
    fn has(&self) -> Vec<String> {
        let all = std::fs::read_dir(&self.0).unwrap();
        let mut all: Vec<String> = all
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        all.sort();
        all
    }

    /// A file with a page for each of `contents`, with the inks `a:cut` and `crease`.
    fn sheet(&self, contents: &[&str]) -> String {
        let count = u32::try_from(contents.len()).unwrap();
        let kids: Vec<String> = (0..count).map(|at| format!("{} 0 R", 10 + at)).collect();
        let tree = format!("<< /Type /Pages /Kids [{}] /Count {count} >>", kids.join(" "));
        let ink = |name: &str| format!("[/Separation /{name} /DeviceGray << /FunctionType 2 /Domain [0 1] /N 1 >>]");
        let spaces = format!(
            "<< /ColorSpace << /Cut {} /Crease {} >> >>",
            ink("a:cut"),
            ink("crease")
        );
        let page = |at: u32| {
            let content = 40 + at;
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 144] /Contents {content} 0 R /Resources {spaces} >>"
            )
        };
        let pages: Vec<String> = (0..count).map(page).collect();
        let contents: Vec<Vec<u8>> = contents.iter().map(|content| stream("", content.as_bytes())).collect();
        let mut objects: Vec<(u32, &[u8])> = vec![(1, b"<< /Type /Catalog /Pages 2 0 R >>"), (2, tree.as_bytes())];
        objects.extend((10..).zip(pages.iter().map(String::as_bytes)));
        objects.extend((40..).zip(contents.iter().map(Vec::as_slice)));
        std::fs::write(self.path("in.pdf"), classic(&objects, "<< /Size SIZE /Root 1 0 R >>")).unwrap();
        self.path("in.pdf")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The exit code, and what is said on either stream.
fn run(args: &[&str]) -> (i32, String) {
    let (code, out, err) = cli(&[&["dieline"], args].concat());
    (code, out + &err)
}

const BOTH: [&str; 4] = ["--ink", "crease", "--ink", "a:cut"];
const LINES: &str = "/Cut CS 0 0 9 9 re S /Crease CS [1] 0 d 1 1 m S 1 1 m 5 5 l S 0 0 m 1 0 l S";

#[test]
fn every_file_goes_where_it_is_told() {
    let folder = Folder::new("all");
    let given = folder.sheet(&[LINES]);
    let [print, crease, cut, dxf] = ["print.pdf", "crease.pdf", "cut.pdf", "both.dxf"].map(|name| folder.path(name));
    let outputs = ["--print", &print, "--lines", &crease, "--lines", &cut, "--dxf", &dxf];
    let (code, said) = run(&[&[given.as_str()], BOTH.as_slice(), &outputs].concat());
    assert_eq!(
        (code, said),
        (
            0,
            format!(
                "{given}\n  - crease: pen 1, outlines: 2, dashed: 2 (solid in a DXF)\n  \
                 - a:cut: pen 2, outlines: 1\n  - empty paths and single points passed over: 1\n  \
                 -> {print}, without the inks\n  -> {crease}, lines of crease\n  -> {cut}, lines of a:cut\n  \
                 -> {dxf}, page 1, 25.400 x 50.800 mm, layers crease (1), a_cut (2)\n"
            )
        )
    );
    assert_eq!(
        folder.has(),
        ["both.dxf", "crease.pdf", "cut.pdf", "in.pdf", "print.pdf"]
    );
    // A drawing for each, in the pens asked for, as data.
    let [one, two] = ["1.dxf", "2.dxf"].map(|name| folder.path(name));
    let outputs = [
        "--dxf", &one, "--dxf", &two, "--pen", "7", "--pen", "5", "--scale", "10", "--json",
    ];
    let (code, said) = run(&[&[given.as_str()], BOTH.as_slice(), &outputs].concat());
    let said: serde_json::Value = serde_json::from_str(&said).unwrap();
    assert_eq!(
        (code, &said["ok"], &said["print"]),
        (0, &true.into(), &serde_json::Value::Null)
    );
    let second = &said["dxf"][1];
    assert_eq!((&second["output"], &second["scale"]), (&two.into(), &10.0.into()));
    assert_eq!(
        (&second["layers"][0]["layer"], &second["layers"][0]["pen"]),
        (&"a_cut".into(), &5.into())
    );
    assert_eq!(second["layers"].as_array().unwrap().len(), 1);
}

#[test]
fn a_drawing_has_one_page() {
    let folder = Folder::new("pages");
    let given = folder.sheet(&["", LINES, "/Cut CS 0 0 9 9 re S"]);
    let (plain, paged) = (folder.path("x.dxf"), folder.path("x-{page}.dxf"));
    let (code, said) = run(&[&[given.as_str()], BOTH.as_slice(), &["--dxf", &plain]].concat());
    assert_eq!(code, 1);
    assert!(
        said.contains("nothing written\n  x there are lines on pages 2, 3, and a DXF has one page"),
        "{said}"
    );
    assert_eq!(
        run(&[&[given.as_str()], BOTH.as_slice(), &["--dxf", &paged]].concat()).0,
        0
    );
    assert_eq!(folder.has(), ["in.pdf", "x-2.dxf", "x-3.dxf"]);
    // Only one page has creases; and where there are no lines there is a drawing all the same.
    assert_eq!(run(&[&given, "--ink", "crease", "--dxf", &plain]).0, 0);
    let bare = folder.sheet(&["", ""]);
    let (code, said) = run(&[&bare, "--ink", "crease", "--dxf", &plain]);
    assert_eq!((code, said.contains("crease: pen 1, outlines: 0")), (0, true), "{said}");
    let (code, said) = run(&[&bare, "--ink", "crease", "--print", &folder.path("p.pdf")]);
    assert!(code == 0 && said.ends_with("p.pdf, without the inks\n"), "{said}");
}

#[test]
fn what_cannot_be_done_leaves_nothing() {
    let folder = Folder::new("refused");
    let many: String = "/Cut cs 1 0 9 9 re f ".repeat(12);
    let pages = vec![many.as_str(); 12];
    let given = folder.sheet(&pages);
    let print = folder.path("print.pdf");
    let (code, said) = run(&[&given, "--ink", "a:cut", "--print", &print]);
    assert_eq!(code, 1);
    assert!(
        said.starts_with(&format!(
            "{given}: nothing written\n  x page 1: a filled area is painted in a:cut"
        )),
        "{said}"
    );
    assert!(said.ends_with("\n  x and 2 more\n"), "{said}");
    assert_eq!(folder.has(), ["in.pdf"]);
    let (code, said) = run(&[&folder.path("none.pdf"), "--ink", "a:cut", "--print", &print]);
    assert_eq!(code, 2);
    assert!(said.contains("  x cannot read the file: "), "{said}");
    // Two inks that one drawing cannot tell apart.
    let given = folder.sheet(&["/Cut CS 0 0 m 1000000000 0 l S"]);
    let (code, said) = run(&[&given, "--ink", "a:cut", "--dxf", &folder.path("x.dxf")]);
    assert!(code == 1 && said.contains("more than 100 m off the page"), "{said}");
}

#[test]
fn usage_errors() {
    let folder = Folder::new("usage");
    let given = folder.sheet(&[LINES]);
    let print = folder.path("print.pdf");
    let bad = |args: &[&str], says: &str| {
        let (code, said) = run(&[&[given.as_str()], args].concat());
        assert_eq!(code, 64, "{args:?}: {said}");
        assert!(said.contains(says), "{args:?}: {said}");
    };
    bad(&["--print", &print], "--ink");
    bad(&["--ink", "a:cut"], "nothing to write: give --print, --lines or --dxf");
    bad(
        &["--ink", "a:cut", "--ink", "a:cut", "--print", &print],
        "an --ink is given twice",
    );
    bad(&["--ink", "a:cut", "--pen", "0", "--print", &print], "--pen");
    bad(
        &[BOTH.as_slice(), &["--pen", "1", "--print", &print]].concat(),
        "--pen is given 1 times for 2 inks",
    );
    bad(
        &["--ink", "a:cut", "--scale", "0", "--print", &print],
        "--scale must be more than 0 and at most 1000, got 0",
    );
    bad(
        &["--ink", "a:cut", "--tolerance-mm", "2", "--print", &print],
        "--tolerance-mm must be from 0.0001 to 1, got 2",
    );
    for option in ["--lines", "--dxf"] {
        let three = [option, "a", option, "b", option, "c"];
        bad(
            &[BOTH.as_slice(), &three].concat(),
            &format!("{option} is given 3 times for 2 inks"),
        );
    }
    bad(
        &["--ink", "a:cut", "--print", &given],
        "is the file itself, which is never written over",
    );
    bad(
        &["--ink", "a:cut", "--print", &print, "--lines", &print],
        "is given for two files",
    );
    bad(
        &["--ink", "a:cut", "--print", &folder.path("no/print.pdf")],
        "cannot write",
    );
    let inks: Vec<String> = (0..256).map(|n| format!("--ink={n}")).collect();
    let inks: Vec<&str> = inks.iter().map(String::as_str).collect();
    bad(&[inks.as_slice(), &["--print", &print]].concat(), "at most 255 inks");
    assert_eq!(folder.has(), ["in.pdf"]);
}
