use crate::callback::Callback;
use crate::error::Error;
use crate::models::{CollisionStrategy, RenameHistory, SymlinkStrategy, TransactionStrategy};
use chrono::{DateTime, Local};
use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use walkdir::WalkDir;

static RE_COUNTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{i(?::(\d+))?\}").expect("valid counter regex"));
static RE_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{date(?::([^}]+))?\}").expect("valid date regex"));
static RE_TRANSFORM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{(u|upper|l|lower|t|title):([^{}]*)\}").expect("valid transform regex")
});

/// Reusable embedded Python interpreter with a pre-compiled script.
struct PythonRunner {
    interp: rustpython_vm::Interpreter,
    code_obj: rustpython_vm::PyRef<rustpython_vm::builtins::PyCode>,
}

impl PythonRunner {
    fn new(script: &str) -> Result<Self, Error> {
        let builder = rustpython_vm::Interpreter::builder(Default::default());
        let ctx = builder.ctx.clone();
        let interp = builder
            .add_native_modules(&rustpython_stdlib::stdlib_module_defs(&ctx))
            .add_frozen_modules(rustpython_pylib::FROZEN_STDLIB)
            .build();
        let code_obj = interp.enter(|vm| {
            vm.compile(
                script,
                rustpython_vm::compiler::Mode::Exec,
                "<script>".to_owned(),
            )
            .map_err(|e| Error::PythonError(format!("{}", e)))
        })?;
        Ok(Self { interp, code_obj })
    }

    fn eval(&self, name: &str, path: &Path) -> Result<String, Error> {
        self.interp.enter(|vm| {
            let scope = vm.new_scope_with_builtins();
            scope
                .globals
                .set_item("name", vm.ctx.new_str(name).into(), vm)
                .map_err(|e| Error::PythonError(format!("{:?}", e)))?;
            scope
                .globals
                .set_item(
                    "path",
                    vm.ctx.new_str(path.to_string_lossy().as_ref()).into(),
                    vm,
                )
                .map_err(|e| Error::PythonError(format!("{:?}", e)))?;

            vm.run_code_obj(self.code_obj.clone(), scope.clone())
                .map_err(|e| {
                    let msg = if let Some(first_arg) = e.args().iter().next() {
                        first_arg
                            .str(vm)
                            .map(|s| s.to_string())
                            .unwrap_or_else(|_| "Unknown Python error".to_string())
                    } else {
                        "Unknown Python error".to_string()
                    };
                    Error::PythonError(msg)
                })?;

            if let Ok(result) = scope.globals.get_item("result", vm) {
                let result_str: String = result.clone().try_into_value(vm).map_err(|_| {
                    Error::PythonError(format!(
                        "The 'result' variable must be a string, but found type '{}'.",
                        result.class().name()
                    ))
                })?;
                return Ok(result_str);
            }

            Err(Error::PythonError(
                "Python script must set the 'result' variable to the new filename.".to_string(),
            ))
        })
    }
}

/// A bulk rename operation.
#[derive(Debug)]
pub struct BulkRename<'a> {
    /// The directory to search for files.
    dir: &'a Path,
    /// The regular expression to match against file names.
    regex: Regex,
    /// The replacement string for matched file names.
    replacement: &'a str,
    /// The strategy for handling collisions.
    collision_strategy: CollisionStrategy,
    /// The extensions to filter by.
    extensions: HashSet<String>,
    /// The patterns to include.
    include_patterns: Vec<Regex>,
    /// The patterns to exclude.
    exclude_patterns: Vec<Regex>,
    /// The maximum depth for recursion.
    max_depth: Option<usize>,
    /// The current counter value for {i}.
    counter: AtomicUsize,
    /// Whether to rename files.
    rename_files: bool,
    /// Whether to rename directories.
    rename_dirs: bool,
    /// The strategy for handling symlinks.
    symlink_strategy: SymlinkStrategy,
    /// The strategy for handling transactions (errors).
    transaction_strategy: TransactionStrategy,
    /// Inline Python script.
    python_script: Option<String>,
    /// Python script file.
    python_file: Option<PathBuf>,
}

impl<'a> BulkRename<'a> {
    /// Creates a new `BulkRename`.
    pub fn new(dir: &'a Path, regex: &'a str, replacement: &'a str) -> Result<Self, Error> {
        if !dir.is_dir() {
            return Err(Error::NotDirError);
        }
        let regex = Regex::new(regex)?;
        Ok(Self {
            dir,
            regex,
            replacement,
            collision_strategy: CollisionStrategy::default(),
            extensions: HashSet::new(),
            include_patterns: Vec::new(),
            exclude_patterns: Vec::new(),
            max_depth: None,
            counter: AtomicUsize::new(1),
            rename_files: true,
            rename_dirs: false,
            symlink_strategy: SymlinkStrategy::default(),
            transaction_strategy: TransactionStrategy::default(),
            python_script: None,
            python_file: None,
        })
    }

    /// Sets the collision strategy.
    pub fn with_collision_strategy(mut self, strategy: CollisionStrategy) -> Self {
        self.collision_strategy = strategy;
        self
    }

    /// Sets whether the regex matching should be case-insensitive.
    pub fn with_case_insensitive(mut self, ignore_case: bool) -> Result<Self, Error> {
        if ignore_case {
            let pattern = self.regex.as_str();
            self.regex = regex::RegexBuilder::new(pattern)
                .case_insensitive(true)
                .build()?;
        }
        Ok(self)
    }

    /// Sets the extensions to filter by.
    pub fn with_extensions(mut self, extensions: HashSet<String>) -> Self {
        self.extensions = extensions;
        self
    }

    /// Sets the patterns to include.
    pub fn with_include_patterns(mut self, patterns: Vec<String>) -> Result<Self, Error> {
        self.include_patterns = patterns
            .into_iter()
            .map(|p| Regex::new(&p))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(self)
    }

    /// Sets the patterns to exclude.
    pub fn with_exclude_patterns(mut self, patterns: Vec<String>) -> Result<Self, Error> {
        self.exclude_patterns = patterns
            .into_iter()
            .map(|p| Regex::new(&p))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(self)
    }

    /// Sets the maximum depth for recursion.
    pub fn with_max_depth(mut self, depth: Option<usize>) -> Self {
        self.max_depth = depth;
        self
    }

    /// Sets the starting value for the counter {i}.
    pub fn with_counter_start(self, start: usize) -> Self {
        self.counter.store(start, Ordering::SeqCst);
        self
    }

    /// Sets whether to rename directories.
    pub fn with_rename_dirs(mut self, rename_dirs: bool) -> Self {
        self.rename_dirs = rename_dirs;
        self
    }

    /// Sets whether to rename files.
    pub fn with_rename_files(mut self, rename_files: bool) -> Self {
        self.rename_files = rename_files;
        self
    }

    /// Sets the symlink strategy.
    pub fn with_symlink_strategy(mut self, strategy: SymlinkStrategy) -> Self {
        self.symlink_strategy = strategy;
        self
    }

    /// Sets the transaction strategy.
    pub fn with_transaction_strategy(mut self, strategy: TransactionStrategy) -> Self {
        self.transaction_strategy = strategy;
        self
    }

    /// Sets the inline Python script.
    pub fn with_python_script(mut self, script: Option<String>) -> Self {
        self.python_script = script;
        self
    }

    /// Sets the Python script file.
    pub fn with_python_file(mut self, file: Option<PathBuf>) -> Self {
        self.python_file = file;
        self
    }

    /// Executes a function `f` for any files that match the specified regex.
    ///
    /// The function `f` is called with the original path and the calculated new path.
    /// It will not be called if the file name remains unchanged after replacement.
    pub fn run<F>(&self, mut f: F)
    where
        F: FnMut(&Path, &Path),
    {
        for (_, old, new) in self.generate_plan() {
            f(&old, &new);
        }
    }

    fn generate_plan(&self) -> Vec<(usize, PathBuf, PathBuf)> {
        let mut walker = WalkDir::new(self.dir);
        if let Some(depth) = self.max_depth {
            walker = walker.max_depth(depth);
        }
        if self.rename_dirs {
            walker = walker.contents_first(true);
        }

        let mut entries: Vec<_> = walker
            .into_iter()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                let ft = entry.file_type();
                if ft.is_symlink() {
                    match self.symlink_strategy {
                        SymlinkStrategy::Ignore => false,
                        SymlinkStrategy::Rename => true,
                        SymlinkStrategy::Follow => true,
                    }
                } else if ft.is_file() {
                    self.rename_files
                } else if self.rename_dirs && ft.is_dir() {
                    // Don't rename the root directory
                    entry.depth() > 0
                } else {
                    false
                }
            })
            .filter(|entry| self.filter_entry(entry))
            .collect();

        // Always sort by depth descending, then by path ascending for predictability
        // and to ensure children are processed before parents when renaming directories.
        entries.sort_by(|a, b| {
            let depth_a = a.depth();
            let depth_b = b.depth();
            depth_b.cmp(&depth_a).then_with(|| a.path().cmp(b.path()))
        });

        let python_runner = match self.init_python_runner() {
            Ok(runner) => runner,
            Err(e) => {
                eprintln!("Error initializing Python script: {}", e);
                return Vec::new();
            }
        };

        let mut plan = Vec::new();
        let mut seen_paths = HashSet::new();
        for entry in entries {
            let path = entry.path();
            let target_path = if entry.file_type().is_symlink()
                && self.symlink_strategy == SymlinkStrategy::Follow
            {
                match fs::read_link(path) {
                    Ok(link) => {
                        if link.is_absolute() {
                            link
                        } else {
                            path.parent().unwrap_or(Path::new("")).join(link)
                        }
                    }
                    Err(_) => path.to_path_buf(),
                }
            } else {
                path.to_path_buf()
            };

            if seen_paths.contains(&target_path) {
                continue;
            }
            seen_paths.insert(target_path.clone());

            self.process_entry(&target_path, python_runner.as_ref(), |old, new| {
                plan.push((entry.depth(), old.to_path_buf(), new.to_path_buf()));
            });
        }
        plan
    }

    fn filter_entry(&self, entry: &walkdir::DirEntry) -> bool {
        if !self.extensions.is_empty() {
            let match_ext = entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| self.extensions.contains(ext))
                .unwrap_or(false);
            if !match_ext {
                return false;
            }
        }

        let path_str = entry.path().to_string_lossy();
        if !self.exclude_patterns.is_empty()
            && self
                .exclude_patterns
                .iter()
                .any(|re| re.is_match(&path_str))
        {
            return false;
        }
        if !self.include_patterns.is_empty()
            && !self
                .include_patterns
                .iter()
                .any(|re| re.is_match(&path_str))
        {
            return false;
        }
        true
    }

    fn init_python_runner(&self) -> Result<Option<PythonRunner>, Error> {
        let script = if let Some(ref s) = self.python_script {
            s.clone()
        } else if let Some(ref f) = self.python_file {
            std::fs::read_to_string(f).map_err(|e| Error::IoError {
                path: f.clone(),
                source: e,
            })?
        } else {
            return Ok(None);
        };
        PythonRunner::new(&script).map(Some)
    }

    fn process_entry<F>(&self, path: &Path, python_runner: Option<&PythonRunner>, mut f: F)
    where
        F: FnMut(&Path, &Path),
    {
        if let Some(old_file_name) = path.file_name().and_then(|n| n.to_str()) {
            let new_name_res = if let Some(runner) = python_runner {
                runner.eval(old_file_name, path)
            } else {
                Ok(self
                    .regex
                    .replace_all(old_file_name, self.replacement)
                    .to_string())
            };

            match new_name_res {
                Ok(new_name) => {
                    if old_file_name != new_name {
                        let processed_name = self.process_dynamic_variables(&new_name, path);
                        if old_file_name != processed_name {
                            let mut new_path = path.to_path_buf();
                            new_path.set_file_name(processed_name);
                            f(path, &new_path);
                        }
                    }
                }
                Err(e) => {
                    eprintln!("Error processing entry {}: {}", path.display(), e);
                }
            }
        }
    }

    /// Performs the bulk rename operation, notifying the provided `callback` of each outcome.
    ///
    /// Files are renamed in place.
    pub fn execute(&self, mut callback: impl Callback) {
        let mut targets = HashSet::new();
        let mut successful_renames = Vec::new();
        let mut failed = false;

        self.run(|old_path, new_path| {
            if failed && self.transaction_strategy != TransactionStrategy::Continue {
                return;
            }

            let final_path = match self.resolve_collision(old_path, new_path, &mut targets) {
                Some(path) => path,
                None => return, // Skip
            };

            match fs::rename(old_path, &final_path) {
                Ok(_) => {
                    callback.on_ok(old_path, &final_path);
                    if self.transaction_strategy != TransactionStrategy::Continue {
                        successful_renames.push((old_path.to_path_buf(), final_path));
                    }
                }
                Err(error) => {
                    callback.on_error(old_path, &final_path, error);
                    if self.transaction_strategy != TransactionStrategy::Continue {
                        failed = true;
                    }
                }
            }
        });

        if failed && self.transaction_strategy == TransactionStrategy::Rollback {
            // Perform rollback
            for (old, new) in successful_renames.into_iter().rev() {
                match fs::rename(&new, &old) {
                    Ok(_) => {
                        callback.on_rollback_ok(&new, &old);
                    }
                    Err(error) => {
                        callback.on_rollback_error(&new, &old, error);
                    }
                }
            }
        }
    }

    /// Resolves a collision for a given path and target path.
    ///
    /// Returns `Some(PathBuf)` if the rename should proceed, or `None` if it should be skipped.
    pub fn resolve_collision(
        &self,
        old_path: &Path,
        new_path: &Path,
        targets: &mut HashSet<PathBuf>,
    ) -> Option<PathBuf> {
        let mut final_path = new_path.to_path_buf();

        match self.collision_strategy {
            CollisionStrategy::Skip => {
                if Self::path_exists(&final_path) && !Self::is_same_file(old_path, &final_path) {
                    return None;
                }
                if targets.contains(&final_path) {
                    return None;
                }
                targets.insert(final_path.clone());
            }
            CollisionStrategy::Overwrite => {
                // Do nothing, just return new_path.
                // Note: We don't track targets here because overwrite allows collisions.
            }
            CollisionStrategy::Suffix => {
                let mut i = 1;
                let stem = new_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                let ext = new_path.extension().and_then(|e| e.to_str());

                loop {
                    let exists = Self::path_exists(&final_path)
                        && !Self::is_same_file(old_path, &final_path);
                    if !exists && !targets.contains(&final_path) {
                        targets.insert(final_path.clone());
                        break;
                    }

                    let new_name = match ext {
                        Some(ext) => format!("{} ({}).{}", stem, i, ext),
                        None => format!("{} ({})", stem, i),
                    };
                    final_path.set_file_name(new_name);
                    i += 1;
                }
            }
        }
        Some(final_path)
    }

    fn process_dynamic_variables(&self, name: &str, path: &Path) -> String {
        let mut result = name.to_string();

        // Handle transformations {u:}, {l:}, {t:}
        result = self.process_transformations(result);

        // Handle {i} and {i:N}
        if result.contains("{i") {
            let i = self.counter.fetch_add(1, Ordering::SeqCst);
            result = RE_COUNTER
                .replace_all(&result, |caps: &regex::Captures| {
                    if let Some(padding) = caps.get(1)
                        && let Ok(p) = padding.as_str().parse::<usize>()
                    {
                        return format!("{:0>width$}", i, width = p);
                    }
                    i.to_string()
                })
                .to_string();
        }

        // Handle {date} and {date:FORMAT}
        if result.contains("{date") {
            let mtime = fs::metadata(path)
                .and_then(|m| m.modified())
                .map(DateTime::<Local>::from)
                .unwrap_or_else(|_| Local::now());

            result = RE_DATE
                .replace_all(&result, |caps: &regex::Captures| {
                    if let Some(fmt) = caps.get(1) {
                        return mtime.format(fmt.as_str()).to_string();
                    }
                    mtime.format("%Y-%m-%d").to_string()
                })
                .to_string();
        }

        result
    }

    fn process_transformations(&self, mut s: String) -> String {
        loop {
            let next = RE_TRANSFORM
                .replace_all(&s, |caps: &regex::Captures| {
                    let transform = caps.get(1).unwrap().as_str();
                    let text = caps.get(2).unwrap().as_str();
                    match transform {
                        "u" | "upper" => text.to_uppercase(),
                        "l" | "lower" => text.to_lowercase(),
                        "t" | "title" => self.to_title_case(text),
                        _ => text.to_string(),
                    }
                })
                .to_string();

            if next == s {
                break;
            }
            s = next;
        }
        s
    }

    fn to_title_case(&self, s: &str) -> String {
        s.split_inclusive(|c: char| !c.is_alphanumeric())
            .map(|word| {
                let mut chars = word.chars();
                match chars.next() {
                    None => String::new(),
                    Some(f) => {
                        if f.is_alphanumeric() {
                            f.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()
                        } else {
                            f.to_string() + chars.as_str()
                        }
                    }
                }
            })
            .collect()
    }

    /// Returns `true` if a directory entry exists at `path` (including broken symlinks).
    fn path_exists(path: &Path) -> bool {
        path.symlink_metadata().is_ok()
    }

    fn is_same_file(p1: &Path, p2: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let (Ok(m1), Ok(m2)) = (fs::metadata(p1), fs::metadata(p2)) {
                return m1.dev() == m2.dev() && m1.ino() == m2.ino();
            }
        }
        #[cfg(windows)]
        {
            if let (Ok(p1_canonical), Ok(p2_canonical)) = (p1.canonicalize(), p2.canonicalize()) {
                return p1_canonical == p2_canonical;
            }
        }
        p1 == p2
    }

    /// Undoes the renames specified in the given `history` in reverse order.
    pub fn undo(history: &RenameHistory, mut callback: impl Callback) {
        for record in history.records.iter().rev() {
            match fs::rename(&record.new_path, &record.old_path) {
                Ok(_) => {
                    callback.on_ok(&record.new_path, &record.old_path);
                }
                Err(error) => {
                    callback.on_error(&record.new_path, &record.old_path, error);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use tempfile::tempdir;

    #[test]
    fn test_bulk_rename_new() {
        let dir = tempdir().unwrap();
        let bulk_rename = BulkRename::new(dir.path(), ".*", "replacement").unwrap();
        assert_eq!(bulk_rename.dir, dir.path());
        assert_eq!(bulk_rename.replacement, "replacement");
        assert_eq!(bulk_rename.collision_strategy, CollisionStrategy::Skip);
    }

    #[test]
    fn test_bulk_rename_new_not_dir() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("file");
        File::create(&file_path).unwrap();
        let result = BulkRename::new(&file_path, ".*", "replacement");
        assert!(matches!(result, Err(Error::NotDirError)));
    }

    #[test]
    fn test_bulk_rename_new_invalid_regex() {
        let dir = tempdir().unwrap();
        let result = BulkRename::new(dir.path(), "[", "replacement");
        assert!(result.is_err());
    }

    #[test]
    fn test_bulk_rename_with_collision_strategy() {
        let dir = tempdir().unwrap();
        let bulk_rename = BulkRename::new(dir.path(), ".*", "replacement")
            .unwrap()
            .with_collision_strategy(CollisionStrategy::Overwrite);
        assert_eq!(bulk_rename.collision_strategy, CollisionStrategy::Overwrite);
    }

    #[test]
    fn test_is_same_file() {
        let dir = tempdir().unwrap();
        let file1 = dir.path().join("file1");
        let file2 = dir.path().join("file2");
        File::create(&file1).unwrap();
        File::create(&file2).unwrap();

        assert!(BulkRename::is_same_file(&file1, &file1));
        assert!(!BulkRename::is_same_file(&file1, &file2));
    }

    #[test]
    fn test_to_title_case() {
        let dir = tempdir().unwrap();
        let bulk_rename = BulkRename::new(dir.path(), ".*", "replacement").unwrap();

        assert_eq!(bulk_rename.to_title_case("hello world"), "Hello World");
        assert_eq!(bulk_rename.to_title_case("HELLO WORLD"), "Hello World");
        assert_eq!(bulk_rename.to_title_case("hello_world"), "Hello_World");
        assert_eq!(bulk_rename.to_title_case("hello-world"), "Hello-World");
        assert_eq!(bulk_rename.to_title_case("123hello"), "123hello");
        assert_eq!(bulk_rename.to_title_case("a b c"), "A B C");
        assert_eq!(bulk_rename.to_title_case("test.txt"), "Test.Txt");
    }

    #[test]
    fn test_resolve_collision_skip() {
        let dir = tempdir().unwrap();
        let old_path = dir.path().join("old");
        let new_path = dir.path().join("new");
        File::create(&new_path).unwrap();

        let bulk_rename = BulkRename::new(dir.path(), ".*", "replacement").unwrap();
        let mut targets = HashSet::new();

        let result = bulk_rename.resolve_collision(&old_path, &new_path, &mut targets);
        assert!(result.is_none());
    }

    #[test]
    fn test_resolve_collision_overwrite() {
        let dir = tempdir().unwrap();
        let old_path = dir.path().join("old");
        let new_path = dir.path().join("new");
        File::create(&new_path).unwrap();

        let bulk_rename = BulkRename::new(dir.path(), ".*", "replacement")
            .unwrap()
            .with_collision_strategy(CollisionStrategy::Overwrite);
        let mut targets = HashSet::new();

        let result = bulk_rename.resolve_collision(&old_path, &new_path, &mut targets);
        assert_eq!(result.unwrap(), new_path);
    }

    #[test]
    fn test_resolve_collision_suffix() {
        let dir = tempdir().unwrap();
        let old_path = dir.path().join("old");
        let new_path = dir.path().join("new.txt");
        File::create(&new_path).unwrap();

        let bulk_rename = BulkRename::new(dir.path(), ".*", "replacement")
            .unwrap()
            .with_collision_strategy(CollisionStrategy::Suffix);
        let mut targets = HashSet::new();

        let result = bulk_rename.resolve_collision(&old_path, &new_path, &mut targets);
        assert_eq!(result.unwrap(), dir.path().join("new (1).txt"));
    }

    #[test]
    fn test_bulk_rename_directories() {
        let dir = tempdir().unwrap();
        let sub_dir = dir.path().join("sub");
        fs::create_dir(&sub_dir).unwrap();
        let file = sub_dir.join("file.txt");
        File::create(&file).unwrap();

        let bulk_rename = BulkRename::new(dir.path(), "sub", "SUB")
            .unwrap()
            .with_rename_files(false)
            .with_rename_dirs(true);

        let plan = bulk_rename.generate_plan();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].1, sub_dir);
        assert_eq!(plan[0].2, dir.path().join("SUB"));
    }

    #[test]
    fn test_bulk_rename_directories_recursive() {
        let dir = tempdir().unwrap();
        let sub_dir = dir.path().join("sub");
        fs::create_dir(&sub_dir).unwrap();
        let sub_sub_dir = sub_dir.join("inner");
        fs::create_dir(&sub_sub_dir).unwrap();

        let bulk_rename = BulkRename::new(dir.path(), ".*", "{u:$0}")
            .unwrap()
            .with_rename_files(false)
            .with_rename_dirs(true);

        let mut plan = bulk_rename.generate_plan();
        // Sort to be consistent with how they will be processed
        plan.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        // Should have "inner" -> "INNER" and "sub" -> "SUB"
        // Because of depth descending sort, "inner" should come first.
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].1, sub_sub_dir);
        assert_eq!(plan[0].2, sub_dir.join("INNER"));
        assert_eq!(plan[1].1, sub_dir);
        assert_eq!(plan[1].2, dir.path().join("SUB"));
    }

    #[test]
    #[cfg(unix)]
    fn test_bulk_rename_symlink_ignore() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("file.txt");
        File::create(&file).unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&file, &link).unwrap();

        let bulk_rename = BulkRename::new(dir.path(), "link", "new_link")
            .unwrap()
            .with_symlink_strategy(SymlinkStrategy::Ignore);

        let plan = bulk_rename.generate_plan();
        assert_eq!(plan.len(), 0);
    }

    #[test]
    #[cfg(unix)]
    fn test_bulk_rename_symlink_rename() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("file.txt");
        File::create(&file).unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&file, &link).unwrap();

        let bulk_rename = BulkRename::new(dir.path(), "link", "new_link")
            .unwrap()
            .with_symlink_strategy(SymlinkStrategy::Rename);

        let plan = bulk_rename.generate_plan();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].1, link);
        assert_eq!(plan[0].2, dir.path().join("new_link.txt"));
    }

    #[test]
    #[cfg(unix)]
    fn test_bulk_rename_symlink_follow() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("file.txt");
        File::create(&file).unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&file, &link).unwrap();

        // Match "file" (the target) through the link
        let bulk_rename = BulkRename::new(dir.path(), "file", "new_file")
            .unwrap()
            .with_symlink_strategy(SymlinkStrategy::Follow);

        let plan = bulk_rename.generate_plan();
        assert_eq!(plan.len(), 1); // Matches "file.txt" and "link.txt" (following to "file.txt"), but de-duplicated

        let paths: Vec<_> = plan.iter().map(|(_, o, _)| o.clone()).collect();
        assert!(paths.contains(&file));
    }

    #[test]
    #[cfg(unix)]
    fn test_resolve_collision_broken_symlink() {
        let dir = tempdir().unwrap();
        let old_path = dir.path().join("old.txt");
        File::create(&old_path).unwrap();
        let broken_link = dir.path().join("target.txt");
        std::os::unix::fs::symlink(dir.path().join("nonexistent.txt"), &broken_link).unwrap();

        let skip_engine = BulkRename::new(dir.path(), ".*", "target.txt").unwrap();
        let mut targets = HashSet::new();
        assert!(
            skip_engine
                .resolve_collision(&old_path, &broken_link, &mut targets)
                .is_none()
        );

        let suffix_engine = BulkRename::new(dir.path(), ".*", "target.txt")
            .unwrap()
            .with_collision_strategy(CollisionStrategy::Suffix);
        let mut targets = HashSet::new();
        assert_eq!(
            suffix_engine
                .resolve_collision(&old_path, &broken_link, &mut targets)
                .unwrap(),
            dir.path().join("target (1).txt")
        );
    }

    #[test]
    fn test_noop_dynamic_transformation_skipped() {
        let dir = tempdir().unwrap();
        File::create(dir.path().join("ALREADY_UPPER.txt")).unwrap();

        let engine = BulkRename::new(dir.path(), r"(.*)\.txt", r"{u:$1}.txt").unwrap();
        let plan = engine.generate_plan();
        assert!(plan.is_empty());
    }
}
