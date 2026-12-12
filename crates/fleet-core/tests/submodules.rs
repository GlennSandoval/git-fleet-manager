use std::{
    ffi::OsStr,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use fleet_core::{submodules, SubmoduleCheckout};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    root: PathBuf,
    parent: PathBuf,
    source: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let unique = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("fleet-submodules-{}-{now}-{unique}", std::process::id()));
        let parent = root.join("parent");
        let source = root.join("source");
        fs::create_dir_all(&parent).unwrap();
        fs::create_dir_all(&source).unwrap();
        for repo in [&parent, &source] {
            git(repo, ["init", "-q"]);
            git(repo, ["config", "user.name", "Test User"]);
            git(repo, ["config", "user.email", "test@example.com"]);
        }
        Self { root, parent, source }
    }

    fn source_commit(&self, contents: &str) -> String {
        fs::write(self.source.join("tracked"), contents).unwrap();
        git(&self.source, ["add", "tracked"]);
        git(&self.source, ["commit", "-qm", contents]);
        git(&self.source, ["rev-parse", "HEAD"])
    }

    fn gitlink(&self, path: &Path, commit: &str) {
        git(&self.parent, [
            OsStr::new("update-index"), OsStr::new("--add"), OsStr::new("--cacheinfo"),
            OsStr::new("160000"), OsStr::new(commit), path.as_os_str(),
        ]);
    }

    fn configure(&self, name: &str, path: &Path, url: &str) {
        let file = self.parent.join(".gitmodules");
        let path_key = format!("submodule.{name}.path");
        let url_key = format!("submodule.{name}.url");
        git(&self.parent, [OsStr::new("config"), OsStr::new("-f"), file.as_os_str(), OsStr::new(&path_key), path.as_os_str()]);
        git(&self.parent, [OsStr::new("config"), OsStr::new("-f"), file.as_os_str(), OsStr::new(&url_key), OsStr::new(url)]);
    }

    fn checkout(&self, path: &Path) {
        let destination = self.parent.join(path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        git(&self.parent, [OsStr::new("clone"), OsStr::new("-q"), OsStr::new("--no-local"), OsStr::new("--"), self.source.as_os_str(), destination.as_os_str()]);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(dir).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" });
    command
}

fn git<I, S>(dir: &Path, args: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = command(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git failed: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
}

#[test]
fn empty_repository_has_no_submodules() {
    let fixture = Fixture::new();
    assert!(submodules(&fixture.parent).unwrap().is_empty());
}

#[test]
fn index_gitlinks_are_reported_even_without_configuration_or_checkout() {
    let fixture = Fixture::new();
    let recorded = fixture.source_commit("first");
    fixture.gitlink(Path::new("missing module"), &recorded);

    let modules = submodules(&fixture.parent).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].path, Path::new("missing module"));
    assert_eq!(modules[0].name, None);
    assert_eq!(modules[0].url, None);
    assert_eq!(modules[0].recorded_commit, recorded);
    assert!(matches!(modules[0].checkout, SubmoduleCheckout::Missing));
}

#[test]
fn checkout_head_and_dirty_state_are_independent_of_recorded_commit() {
    let fixture = Fixture::new();
    let first = fixture.source_commit("first");
    let path = Path::new("nested/module");
    fixture.gitlink(path, &first);
    fixture.configure("configured-name", path, "https://example.invalid/repo.git");
    fixture.checkout(path);
    let second = fixture.source_commit("second");
    fixture.gitlink(path, &second);

    let modules = submodules(&fixture.parent).unwrap();
    assert_eq!(modules.len(), 1);
    let module = &modules[0];
    assert_eq!(module.path, path);
    assert_eq!(module.name.as_deref(), Some("configured-name"));
    assert_eq!(module.url.as_deref(), Some("https://example.invalid/repo.git"));
    assert_eq!(module.recorded_commit, second);
    assert!(matches!(&module.checkout, SubmoduleCheckout::Present { head, dirty: false } if head == &first));

    fs::write(fixture.parent.join(path).join("tracked"), "modified").unwrap();
    let modules = submodules(&fixture.parent).unwrap();
    assert!(matches!(&modules[0].checkout, SubmoduleCheckout::Present { head, dirty: true } if head == &first));

    git(&fixture.parent.join(path), ["checkout", "--", "tracked"]);
    fs::write(fixture.parent.join(path).join("untracked"), "new").unwrap();
    let modules = submodules(&fixture.parent).unwrap();
    assert!(matches!(&modules[0].checkout, SubmoduleCheckout::Present { head, dirty: true } if head == &first));
}

#[test]
fn whitespace_and_newlines_in_paths_round_trip() {
    let fixture = Fixture::new();
    let recorded = fixture.source_commit("first");
    let path = Path::new(" leading space/line\nbreak\t ");
    fixture.gitlink(path, &recorded);
    fixture.configure("odd path", path, "../source with spaces");
    fixture.checkout(path);

    let modules = submodules(&fixture.parent).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].path, path);
    assert_eq!(modules[0].name.as_deref(), Some("odd path"));
    assert_eq!(modules[0].url.as_deref(), Some("../source with spaces"));
    assert!(matches!(&modules[0].checkout, SubmoduleCheckout::Present { head, dirty: false } if head == &recorded));
}

#[cfg(unix)]
#[test]
fn non_utf8_gitlink_path_round_trips() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    let fixture = Fixture::new();
    let recorded = fixture.source_commit("first");
    let path = PathBuf::from(OsString::from_vec(b"non-utf8-\xff".to_vec()));
    fixture.gitlink(&path, &recorded);
    let modules = submodules(&fixture.parent).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].path, path);
    assert_eq!(modules[0].checkout, SubmoduleCheckout::Missing);
}

#[test]
fn working_tree_gitmodules_overrides_staged_configuration() {
    let fixture = Fixture::new();
    let recorded = fixture.source_commit("first");
    let path = Path::new("module");
    fixture.gitlink(path, &recorded);
    fixture.configure("staged-name", path, "staged-url");
    git(&fixture.parent, ["add", ".gitmodules"]);

    fs::write(fixture.parent.join(".gitmodules"), "[submodule \"working-name\"]\n path = module\n url = working-url\n").unwrap();
    let modules = submodules(&fixture.parent).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].name.as_deref(), Some("working-name"));
    assert_eq!(modules[0].url.as_deref(), Some("working-url"));

    fs::remove_file(fixture.parent.join(".gitmodules")).unwrap();
    let modules = submodules(&fixture.parent).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].name, None);
    assert_eq!(modules[0].url, None);
}

#[test]
fn configured_name_can_exist_without_a_url() {
    let fixture = Fixture::new();
    let recorded = fixture.source_commit("first");
    fixture.gitlink(Path::new("module"), &recorded);
    fs::write(fixture.parent.join(".gitmodules"), "[submodule \"named\"]\n path = module\n").unwrap();

    let modules = submodules(&fixture.parent).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].name.as_deref(), Some("named"));
    assert_eq!(modules[0].url, None);
}

#[test]
fn unmerged_gitlink_is_an_error() {
    let fixture = Fixture::new();
    let first = fixture.source_commit("first");
    let second = fixture.source_commit("second");
    let mut child = command(&fixture.parent)
        .args(["update-index", "--index-info"])
        .stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    write!(child.stdin.take().unwrap(), "160000 {first} 1\tmodule\n160000 {first} 2\tmodule\n160000 {second} 3\tmodule\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(submodules(&fixture.parent).is_err());
}

#[test]
fn invalid_or_duplicate_gitmodules_configuration_is_an_error() {
    let fixture = Fixture::new();
    let recorded = fixture.source_commit("first");
    fixture.gitlink(Path::new("module"), &recorded);
    let config = fixture.parent.join(".gitmodules");

    fs::write(&config, "[submodule \"one\"]\n path = module\n url = first\n[submodule \"two\"]\n path = module\n url = second\n").unwrap();
    assert!(submodules(&fixture.parent).is_err());

    fs::write(&config, "[submodule \"one\"]\n path = module\n path = other\n url = first\n").unwrap();
    assert!(submodules(&fixture.parent).is_err());

    fs::write(&config, "[submodule \"one\"]\n path = module\n url = first\n url = second\n").unwrap();
    assert!(submodules(&fixture.parent).is_err());

    fs::write(&config, "[submodule\n").unwrap();
    assert!(submodules(&fixture.parent).is_err());
}

#[test]
fn checkout_directory_inside_parent_is_not_a_submodule_repository() {
    let fixture = Fixture::new();
    let recorded = fixture.source_commit("first");
    fixture.gitlink(Path::new("module"), &recorded);
    fs::create_dir(fixture.parent.join("module")).unwrap();
    fs::write(fixture.parent.join("module").join("not-a-repository"), "content").unwrap();
    assert!(submodules(&fixture.parent).is_err());
}

#[test]
fn nested_submodules_are_not_enumerated() {
    let fixture = Fixture::new();
    let first = fixture.source_commit("first");
    git(&fixture.source, ["update-index", "--add", "--cacheinfo", "160000", &first, "nested"]);
    git(&fixture.source, ["commit", "-qm", "add nested gitlink"]);
    let recorded = git(&fixture.source, ["rev-parse", "HEAD"]);
    fixture.gitlink(Path::new("module"), &recorded);
    fixture.checkout(Path::new("module"));

    let modules = submodules(&fixture.parent).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].path, Path::new("module"));
}

#[test]
fn checkout_without_a_head_is_an_error() {
    let fixture = Fixture::new();
    let recorded = fixture.source_commit("first");
    fixture.gitlink(Path::new("module"), &recorded);
    let checkout = fixture.parent.join("module");
    fs::create_dir(&checkout).unwrap();
    git(&checkout, ["init", "-q"]);

    assert!(submodules(&fixture.parent).is_err());
}

#[test]
fn invalid_parent_repository_is_an_error() {
    let fixture = Fixture::new();
    assert!(submodules(&fixture.root).is_err());
}
