//! The paths, the source lines and the `in_app` rule of the frames.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::event::{Frame, SourceContext, limits};
use crate::options::Options;
use crate::stack::{Frames, is_in};
use crate::value;

/// A larger file gives no source lines.
const MAX_FILE: u64 = 4 * 1024 * 1024;

/// Completes the frames of a client.
#[derive(Debug)]
pub(crate) struct Sources {
    /// The option `project_root`.
    root: Option<String>,
    /// The folder of the build. The first stack with it tells it.
    build_root: Option<String>,
    current: Option<String>,
    context_lines: usize,
    include: Vec<String>,
    exclude: Vec<String>,
}

impl Sources {
    pub(crate) fn new(options: &Options) -> Self {
        let text = |path: &Path| path.to_str().map(|path| slashes(path).trim_end_matches('/').to_owned());
        let rules = |rules: &[String]| rules.iter().map(|rule| slashes(rule)).collect();
        Self {
            root: options.project_root.as_deref().and_then(text),
            build_root: None,
            current: std::env::current_dir().ok().as_deref().and_then(text),
            context_lines: options.context_lines,
            include: rules(&options.in_app_include),
            exclude: rules(&options.in_app_exclude),
        }
    }

    /// Makes the paths of the app relative, and adds the source lines.
    pub(crate) fn complete(&mut self, found: Frames) -> Vec<Frame> {
        if self.build_root.is_none() {
            self.build_root = found.build_root.map(|root| slashes(&root));
        }
        let mut files = HashMap::new();
        let mut frames = found.frames;
        for frame in &mut frames {
            self.complete_frame(frame, &mut files);
        }
        frames
    }

    fn complete_frame(&self, frame: &mut Frame, files: &mut HashMap<String, Option<Vec<String>>>) {
        let mut paths = Vec::new();
        if let Some(file) = frame.file.take() {
            let file = slashes(&file);
            let relative = self.relative(&file);
            paths = vec![relative.clone(), file.clone()];
            if is_library(&file) {
                // The server reads `/vendor/` in the path, so the path stays complete.
                frame.file = Some(file);
            } else {
                frame.file = Some(relative);
                if is_absolute(&file) {
                    let lines = files.entry(file.clone()).or_insert_with_key(|file| read(file));
                    if let (Some(lines), Some(line)) = (lines, frame.line) {
                        frame.context = context(lines, line, self.context_lines);
                    }
                    frame.abs_path = Some(file);
                }
            }
        }
        frame.in_app = self.in_app(frame.module.as_deref(), &paths);
    }

    /// The path from the root of the project. A path that is in no known folder stays as it is.
    fn relative(&self, file: &str) -> String {
        [&self.root, &self.build_root, &self.current]
            .into_iter()
            .flatten()
            .find_map(|root| file.strip_prefix(root.as_str())?.strip_prefix('/'))
            .unwrap_or(file)
            .to_owned()
    }

    /// The result of the rules of the app. `None` when no rule matches: then the server decides. `paths` has the
    /// relative and the absolute path.
    fn in_app(&self, module: Option<&str>, paths: &[String]) -> Option<bool> {
        let is_match = |rule: &String| {
            if rule.contains('/') || rule.starts_with('.') {
                let rule = rule.trim_start_matches("./").trim_end_matches('/');
                paths.iter().any(|path| {
                    path.strip_prefix(rule)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
            } else {
                module.is_some_and(|module| is_in(module, rule))
            }
        };
        if self.exclude.iter().any(is_match) {
            Some(false)
        } else {
            self.include.iter().any(is_match).then_some(true)
        }
    }
}

/// The server reads `/` in the paths.
fn slashes(path: &str) -> String {
    path.replace('\\', "/")
}

fn is_absolute(path: &str) -> bool {
    path.starts_with('/') || path.get(1..3) == Some(":/")
}

/// True for the standard library and for the crates of a registry, of git or of a vendor folder.
fn is_library(path: &str) -> bool {
    path.starts_with("/rustc/")
        || ["/rustlib/src/", "/registry/src/", "/git/checkouts/", "/vendor/"]
            .iter()
            .any(|part| path.contains(part))
}

fn read(path: &str) -> Option<Vec<String>> {
    let data = fs::metadata(path).ok()?;
    if !data.is_file() || data.len() > MAX_FILE {
        return None;
    }
    let text = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&text).lines().map(str::to_owned).collect())
}

fn context(lines: &[String], line: u32, count: usize) -> Option<SourceContext> {
    let index = usize::try_from(line).ok()?.checked_sub(1)?;
    if count == 0 {
        return None;
    }
    let text = |line: &String| value::bounded(line, limits::LINE).to_owned();
    Some(SourceContext {
        line: lines.get(index).map(text)?,
        pre: lines
            .get(index.saturating_sub(count)..index)?
            .iter()
            .map(text)
            .collect(),
        post: lines.iter().skip(index + 1).take(count).map(text).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Folder;

    fn frame(module: &str, file: &str, line: u32) -> Frame {
        Frame {
            module: Some(module.to_owned()),
            file: Some(file.to_owned()),
            line: Some(line),
            ..Frame::default()
        }
    }

    fn complete(options: &Options, frame: Frame) -> Frame {
        let found = Frames {
            frames: vec![frame],
            build_root: Some("/build/shop".to_owned()),
        };
        Sources::new(options).complete(found).remove(0)
    }

    #[test]
    fn the_path_of_the_app_is_relative_and_the_path_of_a_library_stays() {
        let path = |options: Options, file: &str| {
            let frame = complete(&options, frame("a", file, 1));
            (frame.file.unwrap(), frame.abs_path)
        };
        let absolute = "/build/shop/src/orders.rs";
        assert_eq!(
            path(Options::new(), absolute),
            ("src/orders.rs".to_owned(), Some(absolute.to_owned()))
        );
        assert_eq!(
            path(Options::new().project_root("/build"), absolute).0,
            "shop/src/orders.rs"
        );
        assert_eq!(
            path(Options::new().project_root("/build/shop/"), absolute).0,
            "src/orders.rs"
        );
        assert_eq!(path(Options::new(), "/other/src/a.rs").0, "/other/src/a.rs");
        assert_eq!(path(Options::new(), "/build/shop2/src/a.rs").0, "/build/shop2/src/a.rs");
        assert_eq!(
            path(Options::new(), "src/orders.rs"),
            ("src/orders.rs".to_owned(), None)
        );
        assert_eq!(
            path(Options::new().project_root("C:\\shop"), "C:\\shop\\src\\a.rs"),
            ("src/a.rs".to_owned(), Some("C:/shop/src/a.rs".to_owned()))
        );
        for file in [
            "/rustc/0123/library/core/src/option.rs",
            "/home/ana/.rustup/toolchains/stable/lib/rustlib/src/rust/library/core/src/option.rs",
            "/home/ana/.cargo/registry/src/index.crates.io-1/hyper-1.0.0/src/lib.rs",
            "/home/ana/.cargo/git/checkouts/hyper-1/0123/src/lib.rs",
            "/build/shop/vendor/hyper/src/lib.rs",
        ] {
            assert_eq!(path(Options::new(), file), (file.to_owned(), None));
        }
    }

    #[test]
    fn the_source_lines_come_from_the_disk() {
        let folder = Folder::new();
        let text = (1..=20)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let path = folder.write("src/a.rs", &text);
        let at = |line, count| {
            let options = Options::new().project_root(folder.path()).context_lines(count);
            complete(&options, frame("a", path.to_str().unwrap(), line)).context
        };
        let context = at(10, 5).unwrap();
        assert_eq!(context.line, "line 10");
        assert_eq!(context.pre, ["line 5", "line 6", "line 7", "line 8", "line 9"]);
        assert_eq!(context.post, ["line 11", "line 12", "line 13", "line 14", "line 15"]);
        let context = at(1, 2).unwrap();
        assert_eq!((context.pre.len(), context.post.len()), (0, 2));
        assert_eq!((at(21, 5), at(10, 0)), (None, None));
    }

    #[test]
    fn a_library_has_no_source_lines() {
        let folder = Folder::new();
        let path = folder.write("vendor/a/src/lib.rs", "line 1\n");
        assert_eq!(
            complete(&Options::new(), frame("a", path.to_str().unwrap(), 1)).context,
            None
        );
    }

    #[test]
    fn the_rules_of_the_app_set_in_app() {
        let in_app = |options: Options, module: &str, file: &str| complete(&options, frame(module, file, 1)).in_app;
        let app = "/build/shop/src/orders.rs";
        let include = || Options::new().in_app_include(["shop", "hyper::client", "crates/api"]);
        assert_eq!(in_app(Options::new(), "shop::orders", app), None);
        assert_eq!(in_app(include(), "shop::orders", app), Some(true));
        assert_eq!(in_app(include(), "shop", app), Some(true));
        assert_eq!(in_app(include(), "shopping", app), None);
        assert_eq!(
            in_app(include(), "hyper::client::pool", "/a/registry/src/i/hyper/src/x.rs"),
            Some(true)
        );
        assert_eq!(
            in_app(include(), "api", "/build/shop/crates/api/src/lib.rs"),
            Some(true)
        );
        assert_eq!(in_app(include(), "api", "/build/shop/crates/api2/src/lib.rs"), None);
        let exclude = || include().in_app_exclude(["shop::generated", "./src/vendor", "/build/shop/other/"]);
        assert_eq!(in_app(exclude(), "shop::generated::a", app), Some(false));
        assert_eq!(in_app(exclude(), "shop::a", "/build/shop/src/vendor/a.rs"), Some(false));
        assert_eq!(in_app(exclude(), "shop::a", "/build/shop/other/a.rs"), Some(false));
        assert_eq!(in_app(exclude(), "shop::orders", app), Some(true));
    }
}
