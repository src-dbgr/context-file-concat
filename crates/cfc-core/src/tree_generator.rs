//! Generates an ASCII representation of a directory tree.

use crate::{FileItem, IgnoreRules};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// What the directory tree of a document shows
/// ([`Concat::tree_scope`](crate::Concat::tree_scope)).
///
/// More scopes may follow: match with a wildcard arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum TreeScope {
    /// The project: every entry the scan lists, whatever is selected. The tree
    /// tells a reader what else there is.
    #[default]
    Project,
    /// The selection: the files the document has a block for, and the directories
    /// that lead to them. The tree is a table of contents, and as small as the
    /// selection.
    Selection,
}

impl TreeScope {
    /// Every scope, in the order of their declaration.
    pub const ALL: &'static [TreeScope] = &[TreeScope::Project, TreeScope::Selection];

    /// The name of the scope: `project` or `selection`. It is what [`FromStr`]
    /// reads.
    pub fn name(self) -> &'static str {
        match self {
            TreeScope::Project => "project",
            TreeScope::Selection => "selection",
        }
    }
}

impl fmt::Display for TreeScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A text that names no [`TreeScope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownTreeScope(String);

impl fmt::Display for UnknownTreeScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown tree scope `{}`, expected one of:", self.0)?;
        for scope in TreeScope::ALL {
            write!(f, " {scope}")?;
        }
        Ok(())
    }
}

impl std::error::Error for UnknownTreeScope {}

/// Reads a scope from its [name](TreeScope::name), in any ASCII case.
impl FromStr for TreeScope {
    type Err = UnknownTreeScope;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        TreeScope::ALL
            .iter()
            .copied()
            .find(|scope| text.eq_ignore_ascii_case(scope.name()))
            .ok_or_else(|| UnknownTreeScope(text.to_string()))
    }
}

/// The items a tree of a selection is drawn from ([`TreeScope::Selection`]):
/// `selected`, paths of the project at `root`, each as a file, and every directory
/// that leads from the root to one of them, once.
///
/// A selection is made of files, wherever they come from: the scan may not have
/// listed a file that was named, nor the directories it lies in. So the
/// directories are those the paths spell out, not those of a listing.
pub(crate) fn items_of_selection(root: &Path, selected: &[PathBuf]) -> Vec<FileItem> {
    let mut directories: HashSet<&Path> = HashSet::new();
    let mut items = Vec::with_capacity(selected.len());
    let depth_of = |path: &Path| {
        path.strip_prefix(root)
            .map_or(0, |below| below.components().count())
    };
    let item = |path: &Path, is_directory: bool| FileItem {
        path: path.to_path_buf(),
        is_directory,
        depth: depth_of(path),
        parent: path.parent().map(Path::to_path_buf),
        ..Default::default()
    };
    for file in selected {
        let leading = file
            .ancestors()
            .skip(1)
            .take_while(|directory| *directory != root && directory.starts_with(root));
        for directory in leading {
            // What leads to a directory that is known is known.
            if !directories.insert(directory) {
                break;
            }
            items.push(item(directory, true));
        }
        items.push(item(file, false));
    }
    items
}

/// A utility struct for generating an ASCII directory tree.
///
/// This struct is stateless and provides methods as associated functions.
pub struct TreeGenerator;

impl TreeGenerator {
    /// Generates a string representing the directory tree from a list of `FileItem`s.
    ///
    /// It filters the items based on tree-specific ignore patterns before rendering.
    pub fn generate_tree(
        files: &[FileItem],
        root_path: &Path,
        ignore_patterns: &HashSet<String>,
    ) -> String {
        // 1. The tree-specific ignore patterns follow the same rules as the scan's.
        let rules = IgnoreRules::new(root_path, ignore_patterns);
        // Without a rule nothing is asked: most trees have none of their own.
        let nothing_ignored = rules.is_empty();

        // 2. Map the directories to their children, leaving out what the rules
        //    exclude. An excluded directory is not rendered, which hides everything
        //    below it. The keys borrow from the items: no path is copied.
        let mut children_map: HashMap<&Path, Vec<&FileItem>> = HashMap::new();
        for item in files {
            if !nothing_ignored && rules.ignores_entry(&item.path, item.is_directory) {
                continue;
            }
            if let Some(parent) = item.path.parent() {
                children_map.entry(parent).or_default().push(item);
            }
        }

        // 3. Sort the entries of every directory: directories first, then
        //    alphabetically by name.
        //    The entries of a directory differ in the last component of their paths
        //    only, so that is all there is to compare.
        for children in children_map.values_mut() {
            children.sort_by_cached_key(|item| {
                (!item.is_directory, item.path.components().next_back())
            });
        }

        // 4. Generate the ASCII representation.
        let mut result = String::new();
        result.push_str(&root_path.file_name().unwrap_or_default().to_string_lossy());
        result.push_str("/\n");

        // Start the recursive rendering from the root path.
        Self::render_level(&mut result, root_path, &children_map, &mut String::new());

        result
    }

    /// Recursively renders one level of the directory tree. `prefix` is what the
    /// lines of this level begin with; it is the same again when this returns.
    fn render_level(
        result: &mut String,
        parent_path: &Path,
        children_map: &HashMap<&Path, Vec<&FileItem>>,
        prefix: &mut String,
    ) {
        let Some(children) = children_map.get(parent_path) else {
            return;
        };
        let last_index = children.len().saturating_sub(1);
        for (i, item) in children.iter().enumerate() {
            let is_last = i == last_index;

            result.push_str(prefix);
            result.push_str(if is_last { "└── " } else { "├── " });
            result.push_str(if item.is_directory { "📁 " } else { "📄 " });
            result.push_str(&item.path.file_name().unwrap_or_default().to_string_lossy());
            result.push('\n');

            if item.is_directory {
                let level = prefix.len();
                prefix.push_str(if is_last { "    " } else { "│   " });
                Self::render_level(result, &item.path, children_map, prefix);
                prefix.truncate(level);
            }
        }
    }
}

// The tests you already added. No changes needed here.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileItem;
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    /// Helper function to create test items.
    fn create_item(path: &str, is_dir: bool) -> FileItem {
        FileItem {
            path: PathBuf::from(path),
            is_directory: is_dir,
            is_binary: false,
            size: if is_dir { 0 } else { 123 },
            depth: path.split('/').count(),
            parent: Path::new(path).parent().map(|p| p.to_path_buf()),
        }
    }

    #[test]
    fn a_scope_is_read_by_its_name() {
        for scope in TreeScope::ALL {
            assert_eq!(scope.name().parse(), Ok(*scope));
            assert_eq!(scope.name().to_uppercase().parse(), Ok(*scope));
            assert_eq!(scope.to_string(), scope.name());
        }
        assert_eq!(TreeScope::default(), TreeScope::Project);
        let unknown = "files".parse::<TreeScope>().unwrap_err();
        assert_eq!(
            unknown.to_string(),
            "unknown tree scope `files`, expected one of: project selection"
        );
    }

    /// Every directory that leads to a selected file is an item, once, with the
    /// depth and the parent a scan would give it; what lies outside the root has
    /// no place in its tree.
    #[test]
    fn the_items_of_a_selection_are_its_files_and_what_leads_to_them() {
        let root = Path::new("/project");
        let selected = [
            PathBuf::from("/project/src/app/main.rs"),
            PathBuf::from("/project/src/app/view/list.rs"),
            PathBuf::from("/project/src/lib.rs"),
            PathBuf::from("/project/README.md"),
        ];
        let items = items_of_selection(root, &selected);
        let mut listed: Vec<(&str, bool, usize, &str)> = items
            .iter()
            .map(|item| {
                (
                    item.path.to_str().unwrap(),
                    item.is_directory,
                    item.depth,
                    item.parent.as_deref().unwrap().to_str().unwrap(),
                )
            })
            .collect();
        listed.sort();
        assert_eq!(
            listed,
            [
                ("/project/README.md", false, 1, "/project"),
                ("/project/src", true, 1, "/project"),
                ("/project/src/app", true, 2, "/project/src"),
                ("/project/src/app/main.rs", false, 3, "/project/src/app"),
                ("/project/src/app/view", true, 3, "/project/src/app"),
                (
                    "/project/src/app/view/list.rs",
                    false,
                    4,
                    "/project/src/app/view"
                ),
                ("/project/src/lib.rs", false, 2, "/project/src"),
            ]
        );
        assert!(items_of_selection(root, &[]).is_empty());
    }

    #[test]
    fn test_basic_tree_generation() {
        let root_path = Path::new("/project");
        let files = vec![
            create_item("/project/src", true),
            create_item("/project/src/main.rs", false),
            create_item("/project/README.md", false),
        ];
        let ignore_patterns = HashSet::new();

        let tree_output = TreeGenerator::generate_tree(&files, root_path, &ignore_patterns);

        // This is the Insta snapshot assert!
        insta::assert_snapshot!(tree_output);
    }

    #[test]
    fn test_tree_with_ignored_files() {
        let root_path = Path::new("/project");
        let files = vec![
            create_item("/project/src", true),
            create_item("/project/src/main.rs", false),
            create_item("/project/target", true), // This should be ignored
            create_item("/project/target/debug", true),
            create_item("/project/README.md", false),
        ];
        let mut ignore_patterns = HashSet::new();
        ignore_patterns.insert("target/".to_string());

        let tree_output = TreeGenerator::generate_tree(&files, root_path, &ignore_patterns);

        insta::assert_snapshot!(tree_output);
    }

    #[test]
    fn test_realistic_project_structure_with_ignores() {
        let root_path = Path::new("/real-world-project");
        let files = vec![
            // --- Source files (should be kept) ---
            create_item("/real-world-project/src", true),
            create_item("/real-world-project/src/index.js", false),
            create_item("/real-world-project/src/components", true),
            create_item("/real-world-project/src/components/Button.jsx", false),
            // --- Config files (should be kept) ---
            create_item("/real-world-project/.gitignore", false),
            create_item("/real-world-project/package.json", false),
            // --- Ignored top-level directory ---
            create_item("/real-world-project/node_modules", true),
            create_item("/real-world-project/node_modules/react", true),
            create_item("/real-world-project/node_modules/react/index.js", false),
            // --- Ignored build output directory ---
            create_item("/real-world-project/dist", true),
            create_item("/real-world-project/dist/bundle.js", false),
            // --- Ignored binary and image files by extension ---
            create_item("/real-world-project/assets", true),
            create_item("/real-world-project/assets/logo.png", false), // Should be ignored
            create_item("/real-world-project/vendor", true),
            create_item("/real-world-project/vendor/legacy.dll", false), // Should be ignored
        ];

        let mut ignore_patterns = HashSet::new();
        ignore_patterns.insert("node_modules/".to_string());
        ignore_patterns.insert("dist/".to_string());
        ignore_patterns.insert("*.png".to_string());
        ignore_patterns.insert("*.dll".to_string());

        let tree_output = TreeGenerator::generate_tree(&files, root_path, &ignore_patterns);

        insta::assert_snapshot!(tree_output);
    }
}
