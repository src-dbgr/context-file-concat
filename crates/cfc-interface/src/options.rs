//! What a front end asks of a run: the project, the selection of its files and the
//! shape of the document, and how that becomes a run of the facade.
//!
//! A front end reads these options from wherever its caller writes them (the
//! arguments of a command line, the arguments of a tool call) and hands them on
//! here. Nothing here decides what a file is, which files are taken or how a
//! document is laid out: every option is handed to the method of [`Concat`] that it
//! names, and what is not set keeps the default of the facade.

#[cfg(feature = "git")]
use crate::error::Failure;
#[cfg(feature = "git")]
use cfc_core::ChangedFiles;
use cfc_core::{Boundary, CancellationToken, Concat, Format, Header, TreeScope};
use std::path::{Path, PathBuf};

/// The options of a run. A plan and a run that are made of the same options are a
/// plan of exactly that run.
///
/// More options may follow: a front end begins with [`RunOptions::new`] and sets
/// what its caller asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RunOptions {
    /// The directory of the project.
    pub root: PathBuf,
    /// The layout of the document.
    pub format: Format,
    /// Patterns (gitignore syntax) of what is neither embedded nor in the tree, on
    /// top of the ignore files.
    pub ignore: Vec<String>,
    /// Whether `.gitignore` and `.ignore` files are respected.
    pub ignore_files: bool,
    /// Whether the run keeps to its project: reads no link that leads out of it,
    /// nothing that is no file, and no ignore rules from outside
    /// ([`Concat::keep_to_project`]).
    pub keep_to_project: bool,
    /// Where a run that keeps to its project may read the ignore files of the
    /// directories above the project ([`Concat::parent_ignore_files_within`]).
    /// `None`: nowhere.
    pub parent_ignore_files_within: Option<Boundary>,
    /// Patterns (gitignore syntax) a file has to match to be embedded. None: every
    /// file is a candidate.
    pub include: Vec<String>,
    /// The only files that are embedded, as paths of the project. `None`: every
    /// file is a candidate, which is not "none of them"; a list that names no file
    /// is a list, and none of them is one.
    pub files: Option<Vec<PathBuf>>,
    /// Embed only the files that have changed, as git tells them
    /// ([`Concat::changed`]): in the working tree, or since a revision, with their
    /// diff in the document or without. `None`: whether a file has changed is not
    /// asked. A front end makes it of what its caller wrote with
    /// [`changed_files`]. With the feature `git`.
    #[cfg(feature = "git")]
    pub changed: Option<ChangedFiles>,
    /// The extensions a file has to have one of. None: any.
    pub extensions: Vec<String>,
    /// The text the name of a file has to contain.
    pub name_contains: Option<String>,
    /// The text the content of a file has to contain.
    pub content_contains: Option<String>,
    /// Whether `name_contains` and `content_contains` tell upper case from lower
    /// case.
    pub case_sensitive: bool,
    /// Files larger than this many bytes are left out. `None`: the limit of the
    /// facade.
    pub max_file_size: Option<u64>,
    /// Whether a binary file gets a block with a marker instead of being left out.
    pub binary_markers: bool,
    /// Whether the document starts with a directory tree.
    pub tree: bool,
    /// What the tree shows, if there is one: the project, or the selection.
    pub tree_scope: TreeScope,
    /// Patterns of what is hidden from the tree, and from the tree only.
    pub tree_ignore: Vec<String>,
    /// Whether directories without files are left out of the tree.
    pub prune_empty_dirs: bool,
    /// Whether the files are headed by their paths from the project (`true`) or by
    /// their full paths.
    pub relative_paths: bool,
    /// What the document says about itself at its beginning.
    pub header: Header,
    /// The most the document may weigh, in bytes. `None`: no limit.
    pub max_output: Option<u64>,
    /// The most tokens the document may hold: it is made of the files that fit
    /// ([`Concat::token_budget`]). `None`: no budget.
    pub token_budget: Option<u64>,
}

impl RunOptions {
    /// A run over the project at `root` with the defaults of the facade
    /// ([`Concat::new`]).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            format: Format::default(),
            ignore: Vec::new(),
            ignore_files: true,
            keep_to_project: false,
            parent_ignore_files_within: None,
            include: Vec::new(),
            files: None,
            #[cfg(feature = "git")]
            changed: None,
            extensions: Vec::new(),
            name_contains: None,
            content_contains: None,
            case_sensitive: false,
            max_file_size: None,
            binary_markers: false,
            tree: true,
            tree_scope: TreeScope::default(),
            tree_ignore: Vec::new(),
            prune_empty_dirs: false,
            relative_paths: true,
            header: Header::default(),
            max_output: None,
            token_budget: None,
        }
    }

    /// The run of the facade these options describe, cancelled through `cancel`.
    pub fn to_concat(&self, cancel: &CancellationToken) -> Concat<'static> {
        let mut concat = Concat::new(&self.root)
            .ignore(&self.ignore)
            .ignore_files(self.ignore_files)
            .keep_to_project(self.keep_to_project)
            .include(&self.include)
            .extensions(&self.extensions)
            .name_contains(self.name_contains.clone().unwrap_or_default())
            .content_contains(self.content_contains.clone().unwrap_or_default())
            .case_sensitive(self.case_sensitive)
            .binary_markers(self.binary_markers)
            .tree(self.tree)
            .tree_scope(self.tree_scope)
            .tree_ignore(&self.tree_ignore)
            .prune_empty_directories(self.prune_empty_dirs)
            .relative_paths(self.relative_paths)
            .format(self.format)
            .header(self.header.clone())
            .cancel_with(cancel.clone());
        if let Some(readable) = &self.parent_ignore_files_within {
            concat = concat.parent_ignore_files_within(readable.clone());
        }
        if let Some(files) = &self.files {
            concat = concat.only_files(files);
        }
        #[cfg(feature = "git")]
        if let Some(changed) = &self.changed {
            concat = concat.changed(changed.clone());
        }
        // What is not given keeps the default of the facade.
        if let Some(bytes) = self.max_file_size {
            concat = concat.max_file_size(bytes);
        }
        if let Some(bytes) = self.max_output {
            concat = concat.max_output_size(bytes);
        }
        if let Some(tokens) = self.token_budget {
            concat = concat.token_budget(tokens);
        }
        concat
    }
}

/// The option [`RunOptions::changed`], made of the three things a caller writes
/// for it in every front end: whether the run is over the changed files
/// (`changed`), the revision they are told from (`since`), and whether the
/// document shows their diff (`diff`).
///
/// The revision and the diff say something about the changed files, so they need
/// the first: asked for without it, they are a mistake of the caller
/// ([`ErrorKind::Usage`](crate::error::ErrorKind::Usage)), not a wish that is
/// passed over. `changed`, `since` and `diff` are the words of the message; a
/// front end names its options after them. With the feature `git`.
#[cfg(feature = "git")]
pub fn changed_files(
    changed: bool,
    since: Option<&str>,
    diff: bool,
) -> Result<Option<ChangedFiles>, Failure> {
    if !changed {
        return match (since, diff) {
            (None, false) => Ok(None),
            (Some(_), _) => Err(Failure::usage(
                "`since` names the revision the changed files are told from: it needs `changed`",
            )),
            (None, true) => Err(Failure::usage(
                "`diff` shows how the changed files have changed: it needs `changed`",
            )),
        };
    }
    let mut request = ChangedFiles::in_working_tree().with_diff(diff);
    if let Some(revision) = since {
        request = request.since(revision);
    }
    Ok(Some(request))
}

/// Where a run that keeps to the project at `root` may read the ignore files of
/// the directories above it ([`RunOptions::parent_ignore_files_within`]), for a
/// front end whose project is chosen by whoever runs it: in the repository the
/// project lies in ([`cfc_core::repository_root`]). `None` in no repository: there
/// are no rules above such a project, for git as for the run.
///
/// With it a project below the root of its repository is listed as git lists it
/// there, as far as the files of the repository say: what the `.gitignore` of
/// the repository hides is hidden in a directory of it. The files are read by the
/// rule of such a run, each only if it is a regular file inside the repository
/// or a link to one, and nothing above the repository is read. The
/// `.git/info/exclude` of the repository decides as well, where it is a regular
/// file there with no link on the way to it, and so does the global gitignore
/// of the user, as in every run. The files of the run stay those of the project: this
/// widens nothing but where ignore rules come from, and where git is asked for
/// the changed files ([`RunOptions::changed`]).
///
/// A front end that serves directories and takes its projects from a program
/// passes those directories instead, and does not look above them.
pub fn within_repository(root: &Path) -> Option<Boundary> {
    let repository = cfc_core::repository_root(root)?;
    let mut readable = Boundary::new();
    readable.add(&repository).ok()?;
    Some(readable)
}

/// What a caller has asked of a run that decides what the tree of its document
/// shows where the caller has not said ([`tree_scope`]). Each is a reason for the
/// tree of the selection; a run with none of them shows the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Narrowed {
    /// The run is over the files that have changed ([`RunOptions::changed`]).
    pub to_changed_files: bool,
    /// The document has a budget of tokens ([`RunOptions::token_budget`]).
    pub to_token_budget: bool,
}

/// What the tree of a document shows ([`RunOptions::tree_scope`]) for a caller
/// who has `chosen` or has not, in every front end.
///
/// The choice of the caller stands. Without one the tree is that of the project,
/// unless the run is `narrowed` in one of two ways, in which it is that of the
/// selection:
///
/// - The run is over the changed files. Whoever asks what has changed wants to
///   see that, a tree of everything else around it is as large as the project,
///   and it is what makes such a run walk the project instead of the changed
///   files (see [`Concat::tree_scope`]).
/// - The document has a budget of tokens. A tree of the project takes its tokens
///   from the files, however few of them fit, and a tree of a large project is
///   more than a small budget holds; the tree of the selection is the table of
///   contents of what the document has room for.
pub fn tree_scope(chosen: Option<TreeScope>, narrowed: Narrowed) -> TreeScope {
    chosen.unwrap_or(
        match narrowed.to_changed_files || narrowed.to_token_budget {
            true => TreeScope::Selection,
            false => TreeScope::default(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "git")]
    use crate::error::ErrorKind;
    use cfc_core::CoreError;
    use std::fs;

    fn project() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(root.join("notes.txt"), "Main points\n").unwrap();
        fs::write(root.join("logo.png"), [0x89, b'P', b'N', b'G', 0]).unwrap();
        (dir, root)
    }

    fn never() -> CancellationToken {
        CancellationToken::new()
    }

    /// The options a front end has not touched are the run the facade makes of a
    /// directory, and nothing else.
    #[test]
    fn the_defaults_are_those_of_the_facade() {
        let (_dir, root) = project();
        let options = RunOptions {
            header: Header::None,
            ..RunOptions::new(&root)
        };
        let expected = Concat::new(&root).header(Header::None).run().unwrap();

        let output = options.to_concat(&never()).run().unwrap();
        assert_eq!(output.document, expected.document);
        assert_eq!(output.report, expected.report);
    }

    #[test]
    fn every_option_reaches_the_facade() {
        let (_dir, root) = project();
        let options = RunOptions {
            format: Format::Markdown,
            ignore: vec!["*.png".to_string()],
            ignore_files: false,
            include: vec!["src/".to_string(), "*.txt".to_string()],
            extensions: vec!["rs".to_string(), "txt".to_string()],
            name_contains: Some("MAIN".to_string()),
            content_contains: Some("fn main".to_string()),
            case_sensitive: false,
            max_file_size: Some(1000),
            binary_markers: true,
            tree: false,
            tree_ignore: vec!["notes.txt".to_string()],
            prune_empty_dirs: true,
            relative_paths: false,
            header: Header::Timestamp("then".to_string()),
            max_output: Some(100_000),
            token_budget: Some(50_000),
            ..RunOptions::new(&root)
        };
        let expected = Concat::new(&root)
            .format(Format::Markdown)
            .ignore(["*.png"])
            .ignore_files(false)
            .include(["src/", "*.txt"])
            .extensions(["rs", "txt"])
            .name_contains("MAIN")
            .content_contains("fn main")
            .max_file_size(1000)
            .binary_markers(true)
            .tree(false)
            .tree_ignore(["notes.txt"])
            .prune_empty_directories(true)
            .relative_paths(false)
            .header(Header::Timestamp("then".to_string()))
            .max_output_size(100_000)
            .token_budget(50_000)
            .run()
            .unwrap();

        let output = options.to_concat(&never()).run().unwrap();
        assert_eq!(output.document, expected.document);
        assert_eq!(output.report, expected.report);
        assert_eq!(output.report.embedded().count(), 1);
        assert!(output.report.tokens.is_some());

        // The case, the limits of the document and the token to cancel with.
        let case_sensitive = RunOptions {
            case_sensitive: true,
            ..options.clone()
        };
        let report = case_sensitive.to_concat(&never()).run().unwrap().report;
        assert_eq!(report.files, []);
        let too_small = RunOptions {
            max_output: Some(10),
            ..options.clone()
        };
        assert_eq!(
            too_small.to_concat(&never()).run().unwrap_err(),
            CoreError::OutputTooLarge { limit: 10 }
        );
        let no_room = RunOptions {
            token_budget: Some(1),
            ..options.clone()
        };
        assert!(matches!(
            no_room.to_concat(&never()).run().unwrap_err(),
            CoreError::TokenBudgetTooSmall { budget: 1, .. }
        ));
        let cancel = never();
        cancel.cancel();
        assert_eq!(
            options.to_concat(&cancel).run().unwrap_err(),
            CoreError::Cancelled
        );
    }

    #[test]
    fn the_tree_is_that_of_the_selection_for_the_changed_files_and_for_a_budget_unless_chosen() {
        assert_eq!(tree_scope(None, Narrowed::default()), TreeScope::Project);
        for to_changed_files in [false, true] {
            for to_token_budget in [false, true] {
                let narrowed = Narrowed {
                    to_changed_files,
                    to_token_budget,
                };
                assert_eq!(
                    tree_scope(None, narrowed) == TreeScope::Selection,
                    to_changed_files || to_token_budget
                );
                for chosen in [TreeScope::Project, TreeScope::Selection] {
                    assert_eq!(tree_scope(Some(chosen), narrowed), chosen);
                }
            }
        }
    }

    /// What a caller writes about the changed files is one option, or a mistake.
    #[cfg(feature = "git")]
    #[test]
    fn the_revision_and_the_diff_need_the_changed_files() {
        assert_eq!(changed_files(false, None, false), Ok(None));
        assert_eq!(
            changed_files(true, None, false),
            Ok(Some(ChangedFiles::in_working_tree()))
        );
        assert_eq!(
            changed_files(true, Some("v1"), true),
            Ok(Some(
                ChangedFiles::in_working_tree().since("v1").with_diff(true)
            ))
        );
        for (since, diff) in [(Some("v1"), false), (None, true), (Some("v1"), true)] {
            let error = changed_files(false, since, diff).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Usage);
            assert!(error.message.ends_with("it needs `changed`"));
        }
    }

    /// The changed files are those the facade is asked for.
    #[cfg(feature = "git")]
    #[test]
    fn the_changed_files_are_left_to_the_facade() {
        let dir = tempfile::tempdir().unwrap();
        let Some(repository) =
            cfc_test_support::repository::Repository::init(&dir.path().join("project"))
        else {
            return;
        };
        repository.write("a.txt", "one\n");
        repository.write("b.txt", "one\n");
        repository.commit_all("first");
        repository.write("a.txt", "two\n");
        let changed = ChangedFiles::in_working_tree().with_diff(true);
        let options = RunOptions {
            changed: Some(changed.clone()),
            header: Header::None,
            ..RunOptions::new(repository.root())
        };
        let expected = Concat::new(repository.root())
            .header(Header::None)
            .changed(changed)
            .run()
            .unwrap();

        let output = options.to_concat(&never()).run().unwrap();
        assert_eq!(output.document, expected.document);
        assert_eq!(output.report, expected.report);
        assert_eq!(output.report.files.len(), 1);
        assert!(output.document.contains("-one\n+two\n"));
    }

    /// No list of files: all of them are candidates. A list, even one that names
    /// no file: only those it names.
    #[test]
    fn a_list_of_files_that_names_none_takes_none() {
        let (_dir, root) = project();
        let embedded = |files: Option<Vec<PathBuf>>| {
            let options = RunOptions {
                files,
                ..RunOptions::new(&root)
            };
            options
                .to_concat(&never())
                .run()
                .unwrap()
                .report
                .embedded()
                .count()
        };
        assert_eq!(embedded(None), 2);
        assert_eq!(embedded(Some(vec![PathBuf::from("notes.txt")])), 1);
        assert_eq!(embedded(Some(Vec::new())), 0);
    }

    /// Where a run that keeps to its project may read the ignore files above it is
    /// handed to the facade as well.
    #[test]
    fn the_ignore_files_above_the_project_are_left_to_the_facade() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(repo.join("sub")).unwrap();
        fs::write(repo.join(".gitignore"), "*.env\n").unwrap();
        fs::write(repo.join("sub/a.env"), "A=1\n").unwrap();
        fs::write(repo.join("sub/b.txt"), "b\n").unwrap();
        let embedded = |readable: Option<&Path>| {
            let options = RunOptions {
                keep_to_project: true,
                parent_ignore_files_within: readable.map(|directory| {
                    let mut boundary = Boundary::new();
                    boundary.add(directory).unwrap();
                    boundary
                }),
                ..RunOptions::new(repo.join("sub"))
            };
            let report = options
                .to_concat(&never())
                .global_gitignore_of_a_test(&[])
                .run()
                .unwrap()
                .report;
            report.embedded().count()
        };
        assert_eq!(embedded(None), 2);
        assert_eq!(embedded(Some(&repo.join("sub"))), 2);
        assert_eq!(embedded(Some(&repo)), 1);
    }

    /// A run that keeps to a directory of a repository hides there what the
    /// ignore files of the repository hide, when it is told to read them in the
    /// repository; in no repository it is told nothing.
    #[test]
    fn the_repository_of_a_project_is_where_its_ignore_files_above_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(repo.join("sub")).unwrap();
        fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        fs::write(repo.join("sub/.env"), "KEY=1\n").unwrap();
        fs::write(repo.join("sub/b.txt"), "b\n").unwrap();

        for root in [repo.clone(), repo.join("sub")] {
            let readable = within_repository(&root).unwrap();
            assert_eq!(
                readable.directories().collect::<Vec<_>>(),
                [repo.canonicalize().unwrap()]
            );
        }
        let embedded = |parent_ignore_files_within: Option<Boundary>| {
            let options = RunOptions {
                keep_to_project: true,
                parent_ignore_files_within,
                ..RunOptions::new(repo.join("sub"))
            };
            let report = options
                .to_concat(&never())
                .global_gitignore_of_a_test(&[])
                .run()
                .unwrap()
                .report;
            report.embedded().count()
        };
        assert_eq!(embedded(None), 2);
        assert_eq!(embedded(within_repository(&repo.join("sub"))), 1);
        assert!(within_repository(&repo.join("missing")).is_none());
    }

    /// A run that keeps to its project is one of the facade that does.
    #[cfg(unix)]
    #[test]
    fn links_out_of_the_project_are_left_to_the_facade() {
        let (dir, root) = project();
        fs::write(dir.path().join("secret.txt"), "not of this project\n").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), root.join("out.txt")).unwrap();
        let document = |keep_to_project: bool| {
            let options = RunOptions {
                keep_to_project,
                ..RunOptions::new(&root)
            };
            options
                .to_concat(&never())
                .global_gitignore_of_a_test(&[])
                .run()
                .unwrap()
                .document
        };
        assert!(document(false).contains("not of this project"));
        assert!(!document(true).contains("not of this project"));
    }
}
