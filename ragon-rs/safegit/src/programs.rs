//! Which file starts when Ragon starts another program: the one place that looks a name up.
//!
//! The working folder is often a project, whose files the agent and other people write. An entry of
//! `PATH` that is empty or relative (`.`, `bin`, on Windows also `\tools`) names a place in that
//! folder, so a project's own `git` would run outside the sandbox. Such an entry never counts here.
//! What is found has its full name, and the file that was looked at is the file that starts.
//!
//! - [`find`] and [`start`]: a program named without a folder.
//! - [`chosen`] and [`given`]: what a setting of the user names, by name or by path.
//! - [`system`], [`powershell`] and [`shell`]: Windows' own programs, by their full names.
//!
//! On Windows a path given by a setting has its drive or its share, or it is refused; so is a name
//! that ends in a dot or a space, which Windows would drop. A full name gets no ending added: the
//! standard library tries `x.exe` first for every full `x` that does not end in `.exe`, so those are
//! run by the system's own `cmd.exe` ([`Given`]) or refused.
//!
//! A name that leads to no file is refused with a sentence for the user; no command comes out of a
//! refused name. The desktop app and the
//! editor extension keep the same rule in `desktop/electron/src/platform.ts` and
//! `desktop/shared/programs.ts`. Standard library only.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};

/// Whether `path` names one place in whatever folder and on whatever drive it is read: from the
/// root, and on Windows with its drive or its share.
pub fn is_full(path: &Path) -> bool {
    path.is_absolute()
}

/// [`is_full`] for a path of a Windows machine, on any system.
pub fn is_full_on_windows(path: &str) -> bool {
    let slash = |c: char| c == '\\' || c == '/';
    let mut letters = path.chars();
    let start = (letters.next(), letters.next(), letters.next());
    match start {
        (Some(drive), Some(':'), Some(next)) => drive.is_ascii_alphabetic() && slash(next),
        (Some(first), Some(second), Some(_)) if slash(first) && slash(second) => {
            let mut parts = path[2..].split(slash);
            parts.next().is_some_and(|server| !server.is_empty()) && parts.next().is_some_and(|share| !share.is_empty())
        }
        _ => false,
    }
}

/// Whether `file` is a file that can be started.
pub fn runnable(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        file.is_file()
    }
}

/// The folders of `path` that name one place, in their order.
pub fn folders(path: Option<&OsStr>) -> Vec<PathBuf> {
    path.map(|path| std::env::split_paths(path).filter(|folder| is_full(folder)).collect()).unwrap_or_default()
}

fn file_names(name: &str) -> Vec<String> {
    names_on(cfg!(windows), name)
}

/// The file names `name` may stand for, in their order. Windows' endings are added only here.
pub fn names_on(windows: bool, name: &str) -> Vec<String> {
    if !windows {
        return vec![name.to_string()];
    }
    if dropped_end(OsStr::new(name)) {
        return Vec::new();
    }
    let own = name.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase());
    if own.as_deref().is_some_and(|ending| ["com", "exe", "cmd", "bat"].contains(&ending)) {
        return vec![name.to_string()];
    }
    let itself = own.is_some().then(|| name.to_string());
    itself.into_iter().chain([format!("{name}.com"), format!("{name}.exe")]).collect()
}

/// Whether `name` ends in what Windows drops from the end of a file name.
fn dropped_end(name: &OsStr) -> bool {
    matches!(name.as_encoded_bytes().last(), Some(b'.' | b' '))
}

/// `path` with only its full folders: for a program that looks up others by itself. Without a search
/// path it is the system's own. Where none of its folders is full it is an error: an empty search
/// path would mean the folder the program runs in.
pub fn full_path_only(path: Option<&OsStr>) -> io::Result<OsString> {
    let folders = folders(path.or(default_path()));
    if folders.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "PATH names no folder in full. Put the full paths of the programs' folders on PATH.",
        ));
    }
    std::env::join_paths(folders).map_err(io::Error::other)
}

/// Without a search path Unix has one of its own.
fn default_path() -> Option<&'static OsStr> {
    cfg!(unix).then(|| OsStr::new("/bin:/usr/bin"))
}

/// The first `name` that can be started in the full folders of `path`. `name` is a file name; one
/// with a folder in it is not looked for.
pub fn find_in(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    if !is_name(OsStr::new(name)) {
        return None;
    }
    runnable_in(folders(path), name).next()
}

fn runnable_in(folders: impl IntoIterator<Item = PathBuf>, name: &str) -> impl Iterator<Item = PathBuf> {
    let files = file_names(name);
    folders.into_iter()
        .flat_map(move |folder| files.iter().map(|file| folder.join(file)).collect::<Vec<_>>())
        .filter(|file| runnable(file) && way_on(cfg!(windows), file).is_some())
}

/// How a file is started so that no other file can start in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    /// Handed to the system as it is.
    Itself,
    /// Run by the system's own `cmd.exe`, which adds no ending to a name that has one of its own.
    ByShell,
}

/// The way for the full name `file`; none where another file could start.
fn way_on(windows: bool, file: &Path) -> Option<Way> {
    if !windows {
        return Some(Way::Itself);
    }
    match file.extension()?.to_ascii_lowercase().to_str()? {
        "exe" => Some(Way::Itself),
        "com" | "cmd" | "bat" => Some(Way::ByShell),
        _ => None,
    }
}

/// Whether `file` is a script that has to stay open while it runs: only [`Given`] starts it then.
pub fn is_script(file: &Path) -> bool {
    way_on(cfg!(windows), file) == Some(Way::ByShell)
}

/// Whether `value` is a name without a folder.
fn is_name(value: &OsStr) -> bool {
    let mut parts = Path::new(value).components();
    matches!((parts.next(), parts.next()), (Some(std::path::Component::Normal(part)), None) if part == value)
}

/// `name` on this process's `PATH`. On Windows Ragon's own folder and the system's come first, as
/// they do for the standard library.
pub fn find(name: &str) -> io::Result<PathBuf> {
    find_with(name, std::env::var_os("PATH").as_deref())
}

/// [`find`] with the search path that the program itself gets, where that is not this process's.
pub fn find_with(name: &str, path: Option<&OsStr>) -> io::Result<PathBuf> {
    if !is_name(OsStr::new(name)) {
        return Err(missing(name));
    }
    runnable_in(search_folders(path), name).next().ok_or_else(|| missing(name))
}

fn search_folders(path: Option<&OsStr>) -> Vec<PathBuf> {
    let search = folders(path.or(default_path()));
    #[cfg(windows)]
    let search = {
        let own = std::env::current_exe().ok().and_then(|own| own.parent().map(Path::to_path_buf));
        let root = system_root();
        own.into_iter().chain([root.join("System32"), root]).chain(search).collect()
    };
    search
}

fn missing(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("{name} was not found in the folders that PATH names in full. Install it, or put the full path of its folder on PATH."),
    )
}

/// A command that starts `name` by the full name [`find`] gives. Where there is none, every start of
/// it answers with the reason. A full path stays what it is; any other path leads to no file.
pub fn start(name: &str) -> Given {
    let found = if is_full(Path::new(name)) { chosen(OsStr::new(name), Path::new(".")) } else { find(name) };
    found.and_then(Given::new).unwrap_or_else(|error| Given::refused(name, error))
}

/// A command for exactly one file, or for none: then it holds the reason, and [`Given::spawn`],
/// [`Given::status`] and [`Given::output`] answer with it.
///
/// On Windows a `.cmd` or `.bat` is read line by line while it runs, so it stays open here, read
/// sharing only, and nobody can change, rename or remove it until its shell has ended. That is why
/// this is no [`Command`], and gives one out only for a program that needs no holding.
#[derive(Debug)]
pub struct Given {
    command: Command,
    program: PathBuf,
    refused: Option<io::Error>,
    script: Option<Script>,
}

/// A file that `cmd.exe` runs, held open, and the words for it until the line is written.
#[derive(Debug)]
struct Script {
    file: std::fs::File,
    words: Option<Vec<OsString>>,
}

impl Given {
    fn new(program: PathBuf) -> io::Result<Self> {
        let (command, script) = match way_on(cfg!(windows), &program) {
            Some(Way::Itself) => (Command::new(&program), None),
            Some(Way::ByShell) => {
                let file = held(&program).map_err(|error| io::Error::new(error.kind(), format!("{} cannot be read: {error}", program.display())))?;
                (Command::new(interpreter()?), Some(Script { file, words: Some(Vec::new()) }))
            }
            None => return Err(no_way(&program)),
        };
        Ok(Self { command, program, refused: None, script })
    }

    fn refused(name: &str, error: io::Error) -> Self {
        Self { command: Command::new(name), program: name.into(), refused: Some(error), script: None }
    }

    /// The file that starts; none where the name was refused.
    pub fn program(&self) -> Option<&Path> {
        self.refused.is_none().then_some(self.program.as_path())
    }

    pub fn arg(&mut self, word: impl AsRef<OsStr>) -> &mut Self {
        match &mut self.script {
            Some(Script { words: Some(words), .. }) => words.push(word.as_ref().to_os_string()),
            // The line of a script is written at its first start.
            Some(_) => self.refused = Some(io::Error::other("a script that was started takes no more arguments")),
            None => {
                self.command.arg(word);
            }
        }
        self
    }

    pub fn args(&mut self, words: impl IntoIterator<Item = impl AsRef<OsStr>>) -> &mut Self {
        for word in words {
            self.arg(word);
        }
        self
    }

    pub fn env(&mut self, name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.configure(|command| {
            command.env(name, value);
        })
    }

    pub fn envs(&mut self, vars: impl IntoIterator<Item = (impl AsRef<OsStr>, impl AsRef<OsStr>)>) -> &mut Self {
        self.configure(|command| {
            command.envs(vars);
        })
    }

    pub fn env_remove(&mut self, name: impl AsRef<OsStr>) -> &mut Self {
        self.configure(|command| {
            command.env_remove(name);
        })
    }

    pub fn env_clear(&mut self) -> &mut Self {
        self.configure(|command| {
            command.env_clear();
        })
    }

    pub fn current_dir(&mut self, folder: impl AsRef<Path>) -> &mut Self {
        self.configure(|command| {
            command.current_dir(folder);
        })
    }

    pub fn stdin(&mut self, from: impl Into<Stdio>) -> &mut Self {
        self.configure(|command| {
            command.stdin(from);
        })
    }

    pub fn stdout(&mut self, to: impl Into<Stdio>) -> &mut Self {
        self.configure(|command| {
            command.stdout(to);
        })
    }

    pub fn stderr(&mut self, to: impl Into<Stdio>) -> &mut Self {
        self.configure(|command| {
            command.stderr(to);
        })
    }

    /// Sets on the command what this type has no method for (a process group, creation flags). It is
    /// for settings only: words go through [`Given::arg`], starts through the methods below.
    pub fn configure(&mut self, set: impl FnOnce(&mut Command)) -> &mut Self {
        set(&mut self.command);
        self
    }

    fn ready(&mut self) -> io::Result<&mut Command> {
        if let Some(error) = &self.refused {
            return Err(io::Error::new(error.kind(), error.to_string()));
        }
        if let Some(words) = self.script.as_mut().and_then(|script| script.words.take()) {
            add_line(&mut self.command, &script_line(&self.program, &words)?);
        }
        Ok(&mut self.command)
    }

    /// `error` of a start, by the name of the file where that is what is missing.
    fn named(&self, error: io::Error) -> io::Error {
        if self.refused.is_none() && error.kind() == io::ErrorKind::NotFound && !runnable(&self.program) {
            return io::Error::new(io::ErrorKind::NotFound, format!("{} was not found.", self.program.display()));
        }
        error
    }

    /// Starts it. A script stays open until its shell has ended, also when the answer is dropped.
    pub fn spawn(&mut self) -> io::Result<Started> {
        let child = self.ready().and_then(Command::spawn).map_err(|error| self.named(error))?;
        let script = self.script.as_ref().map(|script| script.file.try_clone()).transpose();
        // Without a hold of its own the child cannot outlive this command: it ends here.
        let mut started = Started { child: Some(child), script: None };
        match script {
            Ok(script) => started.script = script,
            Err(error) => {
                let _ = started.kill();
                let _ = started.wait();
                return Err(error);
            }
        }
        Ok(started)
    }

    pub fn status(&mut self) -> io::Result<ExitStatus> {
        self.ready().and_then(Command::status).map_err(|error| self.named(error))
    }

    pub fn output(&mut self) -> io::Result<Output> {
        self.ready().and_then(Command::output).map_err(|error| self.named(error))
    }

    /// The command alone, for a caller that starts it another way (an async runtime, `exec`) or lets
    /// the child outlive this process. Nothing would hold a script then, so a script is refused.
    pub fn into_program(mut self) -> io::Result<Command> {
        self.ready()?;
        if self.script.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} is a script, and this start needs a program (.exe). Give the full path of the program that the script runs.", self.program.display()),
            ));
        }
        Ok(self.command)
    }
}

/// A child of [`Given::spawn`], with its script held.
#[derive(Debug)]
pub struct Started {
    child: Option<Child>,
    script: Option<std::fs::File>,
}

impl Started {
    /// [`Child::wait_with_output`].
    pub fn wait_with_output(mut self) -> io::Result<Output> {
        self.child.take().expect("a child until it is dropped").wait_with_output()
    }
}

impl From<Child> for Started {
    fn from(child: Child) -> Self {
        Self { child: Some(child), script: None }
    }
}

impl std::ops::Deref for Started {
    type Target = Child;

    fn deref(&self) -> &Child {
        self.child.as_ref().expect("a child until it is dropped")
    }
}

impl std::ops::DerefMut for Started {
    fn deref_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("a child until it is dropped")
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if let (Some(mut child), Some(script)) = (self.child.take(), self.script.take())
            && !matches!(child.try_wait(), Ok(Some(_)))
        {
            std::thread::spawn(move || {
                let _ = child.wait();
                drop(script);
            });
        }
    }
}

#[cfg(windows)]
fn held(file: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(file)
}

#[cfg(not(windows))]
fn held(file: &Path) -> io::Result<std::fs::File> {
    std::fs::File::open(file)
}

/// The `cmd.exe` that runs a script: the system says where it is, no variable.
#[cfg(windows)]
fn interpreter() -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = [0u16; 1024];
    // SAFETY: the buffer is as long as said.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(io::Error::other("Windows does not say where its system folder is"));
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length])).join("cmd.exe"))
}

#[cfg(not(windows))]
fn interpreter() -> io::Result<PathBuf> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
fn add_line(command: &mut Command, line: &str) {
    std::os::windows::process::CommandExt::raw_arg(command, line);
}

#[cfg(not(windows))]
fn add_line(command: &mut Command, line: &str) {
    command.arg(line);
}

/// What `cmd.exe` gets to run `script` with `words`, quoted by the rules of the standard library's own
/// start of a batch file (`make_bat_command_line` in its `sys/args/windows.rs`). It is repeated here
/// because the library starts `script.exe` where there is one, whatever file was named.
fn script_line(script: &Path, words: &[OsString]) -> io::Result<String> {
    let invalid = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, format!("{} {why}", script.display()));
    let name = script.to_str().filter(|name| !name.contains(['"', '\0', '\r', '\n']) && !name.ends_with('\\'));
    // `/e:ON` turns on the command extensions that the `%` below needs, `/v:OFF` the `!` variables off.
    let mut line = format!("/e:ON /v:OFF /d /c \"\"{}\"", name.ok_or_else(|| invalid("cannot be named to the system's shell."))?);
    // A `%` in the script's own name would be read as a variable, and another file would run.
    if name.is_some_and(|name| name.contains('%')) {
        return Err(invalid("has a % in its path, which the system's shell reads as a variable."));
    }
    for word in words {
        let word = word.to_str().filter(|word| !word.contains(['\0', '\r', '\n']));
        let word = word.ok_or_else(|| invalid("is a script, and one of its arguments has a character that a script cannot be given."))?;
        line.push(' ');
        add_word(&mut line, word);
    }
    line.push('"');
    Ok(line)
}

fn add_word(line: &mut String, word: &str) {
    let plain = |c: char| if c.is_ascii() { c.is_ascii_alphanumeric() || r"#$*+-./:?@\_".contains(c) } else { !c.is_control() };
    let quoted = word.is_empty() || word.ends_with('\\') || !word.chars().all(plain);
    if quoted {
        line.push('"');
    }
    let mut backslashes = 0;
    for c in word.chars() {
        match c {
            '\\' => backslashes += 1,
            _ => {
                if c == '"' {
                    // Twice the backslashes before it, and the quote itself twice.
                    line.extend(std::iter::repeat_n('\\', backslashes));
                    line.push('"');
                } else if c == '%' {
                    // An empty part of a variable that always exists, so that no other one is read.
                    line.push_str("%%cd:~,");
                }
                backslashes = 0;
            }
        }
        line.push(c);
    }
    if quoted {
        line.extend(std::iter::repeat_n('\\', backslashes));
        line.push('"');
    }
}

/// A command that starts `program`, a name or a path as in [`chosen`]; an error where there is none.
pub fn given(program: impl AsRef<OsStr>) -> io::Result<Given> {
    given_with(program, std::env::var_os("PATH").as_deref())
}

/// Starts the user's chosen program. For a bare name, continue the same full-path search if
/// starting a candidate reports it missing, for example when its interpreter is unavailable.
pub fn spawn_given(program: &str, configure: impl Fn(&mut Given)) -> io::Result<Started> {
    let spawn = |mut command: Given| {
        configure(&mut command);
        command.spawn()
    };
    if !is_name(OsStr::new(program)) {
        return given(program).and_then(spawn);
    }

    let path = std::env::var_os("PATH");
    for file in runnable_in(search_folders(path.as_deref()), program) {
        match Given::new(file).and_then(&spawn) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => return result,
        }
    }
    Err(missing(program))
}

/// [`given`] with the search path that the program itself gets.
pub fn given_with(program: impl AsRef<OsStr>, path: Option<&OsStr>) -> io::Result<Given> {
    given_in(program, Path::new("."), path)
}

/// [`given_with`] for a program that starts in `folder`, where a relative path is read (not on Windows).
pub fn given_in(program: impl AsRef<OsStr>, folder: &Path, path: Option<&OsStr>) -> io::Result<Given> {
    chosen_with(program.as_ref(), folder, path).and_then(Given::new)
}

fn no_way(file: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{} does not end in .exe, .com, .cmd or .bat, so Windows may start another file. Give the full name of the file.", file.display()),
    )
}

/// What the user's setting `value` names. A name is looked up as in [`find`]. A path is the user's own
/// choice and started as it is. One that is not full is read in `folder`, where the program starts; on
/// Windows it is refused.
pub fn chosen(value: &OsStr, folder: &Path) -> io::Result<PathBuf> {
    chosen_with(value, folder, std::env::var_os("PATH").as_deref())
}

/// [`chosen`] with the search path that the program itself gets.
pub fn chosen_with(value: &OsStr, folder: &Path, path: Option<&OsStr>) -> io::Result<PathBuf> {
    chosen_on(cfg!(windows), value, folder, path)
}

fn chosen_on(windows: bool, value: &OsStr, folder: &Path, path: Option<&OsStr>) -> io::Result<PathBuf> {
    if is_name(value) {
        return find_with(&value.to_string_lossy(), path);
    }
    let given = Path::new(value);
    let refused = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, format!("{} {why} Give its full path.", given.display()));
    if value.is_empty() || (windows && dropped_end(value)) {
        return Err(refused("does not name a program."));
    }
    if is_full(given) {
        return if way_on(windows, given).is_some() { Ok(given.to_path_buf()) } else { Err(no_way(given)) };
    }
    if windows {
        return Err(refused("does not say which drive and folder it is in."));
    }
    Ok(std::path::absolute(folder)?.join(given))
}

/// Where Windows is: `SystemRoot`, or the usual folder where that names no full path.
pub fn system_root() -> PathBuf {
    root_of(std::env::var_os("SystemRoot").as_deref())
}

fn root_of(given: Option<&OsStr>) -> PathBuf {
    given.map(PathBuf::from).filter(|root| is_full(root)).unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// A program of Windows itself; `name` may hold a folder below `System32`.
pub fn system(name: &str) -> PathBuf {
    system_root().join("System32").join(name)
}

/// Windows' own PowerShell.
pub fn powershell() -> PathBuf {
    system(r"WindowsPowerShell\v1.0\powershell.exe")
}

/// `cmd.exe`: `ComSpec`, or the system's own where that names no full path.
pub fn shell() -> PathBuf {
    shell_of(std::env::var_os("ComSpec").as_deref())
}

fn shell_of(given: Option<&OsStr>) -> PathBuf {
    given.map(PathBuf::from).filter(|shell| is_full(shell) && way_on(true, shell) == Some(Way::Itself)).unwrap_or_else(|| system("cmd.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_not_a_path() {
        for name in ["git", "git.exe", "g++"] {
            assert!(is_name(OsStr::new(name)), "{name}");
        }
        for path in ["", ".", "..", "./git", "bin/git", "/usr/bin/git", "git/"] {
            assert!(!is_name(OsStr::new(path)), "{path}");
        }
    }

    #[test]
    fn only_full_folders_of_the_search_path_count() {
        let full = if cfg!(windows) { r"C:\tools" } else { "/tools" };
        let mut entries = vec!["", ".", "bin", "../bin"];
        if cfg!(windows) {
            entries.extend([r"\tools", "C:tools"]);
        }
        entries.push(full);
        let path = std::env::join_paths(entries).unwrap();
        assert_eq!(folders(Some(&path)), [PathBuf::from(full)]);
        assert!(folders(None).is_empty());
    }

    /// An empty search path would mean the folder the command runs in.
    #[test]
    fn a_search_path_that_names_no_folder_in_full_is_refused() {
        let said = |path: Option<&OsStr>| format!("{:?}", full_path_only(path));
        for path in ["", ".", "bin"] {
            let said = said(Some(OsStr::new(path)));
            assert!(said.contains("PATH names no folder in full"), "{path:?}: {said}");
        }
        let full = std::env::temp_dir();
        let mixed = said(Some(&std::env::join_paths([Path::new("bin"), &full]).unwrap()));
        assert_eq!(mixed, format!("Ok({:?})", std::env::join_paths([&full]).unwrap()));
        #[cfg(unix)]
        assert_eq!(said(None), r#"Ok("/bin:/usr/bin")"#, "no search path at all is the system's own");
    }

    #[test]
    fn a_chosen_path_is_read_where_the_program_starts() {
        let folder = std::env::temp_dir();
        // Windows refuses a relative path, and a full name there has its ending.
        if cfg!(unix) {
            assert_eq!(chosen(OsStr::new("./tool"), &folder).unwrap(), folder.join("./tool"));
        }
        let full = folder.join("tool.exe");
        assert_eq!(chosen(full.as_os_str(), Path::new("elsewhere")).unwrap(), full);
        assert!(chosen(OsStr::new(""), &folder).unwrap_err().to_string().contains("full path"));
        let refused = chosen(OsStr::new("no-such-ragon-program"), &folder).unwrap_err();
        assert!(refused.to_string().contains("no-such-ragon-program was not found"), "{refused}");
    }

    /// Whatever folder the caller names: on Windows the user's own path is full or refused.
    #[test]
    fn a_relative_path_is_refused_on_windows_also_with_a_full_folder() {
        let folder = std::env::temp_dir();
        for value in ["bin/tool.exe", "./tool.exe", "../tool.exe"] {
            let refused = chosen_on(true, OsStr::new(value), &folder, None);
            assert_eq!(refused.as_ref().unwrap_err().kind(), io::ErrorKind::InvalidInput, "{value}: {refused:?}");
            if cfg!(unix) {
                assert_eq!(chosen_on(false, OsStr::new(value), &folder, None).unwrap(), folder.join(value));
            }
        }
    }

    #[test]
    fn a_missing_program_does_not_start_and_says_what_to_do() {
        let name = "no-such-ragon-program";
        for refused in [start(name).status().map(drop), start(name).output().map(drop), start(name).spawn().map(drop), start(name).into_program().map(drop)] {
            let error = refused.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
            assert!(error.to_string().contains("no-such-ragon-program was not found") && error.to_string().contains("full path of its folder on PATH"), "{error}");
        }
        assert_eq!(start(name).program(), None);
        let own = std::env::current_exe().unwrap();
        assert_eq!(start(own.to_str().unwrap()).program(), Some(own.as_path()));
        assert!(start("bin/tool").program().is_none() && start("bin/tool").status().is_err());
        // A full name with no file is refused by that name.
        let gone = std::env::temp_dir().join("no-such-ragon-program.exe");
        let error = given(&gone).unwrap().status().unwrap_err();
        assert!(error.kind() == io::ErrorKind::NotFound && error.to_string().contains(gone.to_str().unwrap()), "{error}");
    }

    #[test]
    fn a_file_starts_only_in_a_way_that_starts_no_other() {
        let on = |name: &str| way_on(true, Path::new(name));
        assert_eq!([on("tool.exe"), on("tool.EXE")], [Some(Way::Itself); 2]);
        assert_eq!([on("tool.com"), on("code.cmd"), on("build.BAT")], [Some(Way::ByShell); 3]);
        assert_eq!([on("tool"), on("python3.12"), on("tool.ps1"), on("tool.exe.")], [None; 4]);
        assert_eq!(way_on(false, Path::new("tool")), Some(Way::Itself));
        let folder = std::env::temp_dir();
        let refused = chosen_on(true, folder.join("tool").as_os_str(), &folder, None).unwrap_err();
        assert!(refused.to_string().contains("full name of the file"), "{refused}");
    }

    /// The expected lines are what the standard library gives `cmd.exe` for the same words.
    #[test]
    fn a_scripts_words_reach_it_as_they_are() {
        let line = |words: &[&str]| script_line(Path::new(r"C:\my tools\code.cmd"), &words.iter().map(OsString::from).collect::<Vec<_>>());
        let start = r#"/e:ON /v:OFF /d /c ""C:\my tools\code.cmd""#;
        for (words, end) in [
            (&[][..], r#"""#),
            (&["--install-extension", r"C:\t\a.vsix"], r#" --install-extension C:\t\a.vsix""#),
            (&["a b", ""], r#" "a b" """"#),
            (&["a&calc", "x|y>z"], r#" "a&calc" "x|y>z"""#),
            (&[r"C:\end\"], r#" "C:\end\\"""#),
            (&[r#"say "hi""#], r#" "say ""hi"""""#),
            (&[r#"\""#], r#" "\\"""""#),
            (&["%PATH%"], r#" "%%cd:~,%PATH%%cd:~,%"""#),
        ] {
            assert_eq!(line(words).unwrap(), format!("{start}{end}"), "{words:?}");
        }
        for word in ["two\nlines", "a\rb", "a\0b"] {
            assert!(line(&[word]).is_err(), "{word:?}");
        }
        assert!(script_line(Path::new(r"C:\%TEMP%\x.cmd"), &[]).is_err());
    }

    #[test]
    fn windows_endings_are_added_to_a_bare_name_only() {
        assert_eq!(names_on(false, "git"), ["git"]);
        assert_eq!(names_on(true, "git"), ["git.com", "git.exe"]);
        assert_eq!(names_on(true, "python3.12"), ["python3.12", "python3.12.com", "python3.12.exe"]);
        for whole in ["git.exe", "code.CMD", "more.com", "build.bat"] {
            assert_eq!(names_on(true, whole), [whole]);
        }
        for dropped in ["git.", "git ", "git.exe."] {
            assert!(names_on(true, dropped).is_empty(), "{dropped:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_path_without_its_drive_or_with_a_dropped_end_is_refused() {
        let folder = std::env::temp_dir();
        for value in [r"\tools\x.exe", "/tools/x.exe", "C:x.exe", r"C:\tools\x.exe.", r"C:\tools\x.exe "] {
            assert_eq!(chosen(OsStr::new(value), &folder).unwrap_err().kind(), io::ErrorKind::InvalidInput, "{value:?}");
        }
        assert_eq!(given(r"bin\x.exe").unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(windows)]
    #[test]
    fn a_full_name_gets_no_ending_and_a_script_is_held_until_its_shell_ends() {
        let folder = std::env::temp_dir().join(format!("ragon programs held {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("tool.exe"), "").unwrap();
        assert!(given(folder.join("tool")).is_err());
        let script = folder.join("tool.cmd");
        // The program that the standard library would start for `tool.cmd`.
        std::fs::copy(system("where.exe"), folder.join("tool.cmd.exe")).unwrap();
        // The quotes stay: without them `echo` would read the `&` of a word as its own.
        std::fs::write(&script, "@echo \"[%~1][%~2]\"\r\n@if \"%~1\"==\"wait\" ping -n 3 127.0.0.1 >nul\r\n@exit /b 7\r\n").unwrap();
        let closed = || std::fs::OpenOptions::new().write(true).open(&script).is_err();
        let mut command = given(&script).unwrap();
        let said = command.args(["a b&c", "%PATH%"]).output().unwrap();
        assert_eq!((said.status.code(), String::from_utf8_lossy(&said.stdout).trim()), (Some(7), "\"[a b&c][%PATH%]\""));
        assert!(closed() && std::fs::remove_file(&script).is_err());
        assert!(command.into_program().is_err() && !closed());
        // The command is gone at once; the child, and then not even that, is what is left.
        let mut child = given(&script).unwrap().arg("wait").stdout(Stdio::null()).spawn().unwrap();
        assert!(closed(), "while it runs");
        assert_eq!(child.wait().unwrap().code(), Some(7));
        drop(child);
        assert!(!closed(), "after its end");
        drop(given(&script).unwrap().arg("wait").stdout(Stdio::null()).spawn().unwrap());
        assert!(closed(), "without anybody who waits");
        let ends = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while closed() {
            assert!(std::time::Instant::now() < ends, "held after its end");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// A script that hands its words on keeps them quoted, as `.cmd` shims do with `%*`: what follows an
    /// `&` in a word stays part of the word. A script that takes the quotes off and leaves the word bare
    /// reads it as its own commands; the last case shows that, and that the marker is how it is seen.
    #[cfg(windows)]
    #[test]
    fn an_argument_with_an_ampersand_starts_no_second_command() {
        let folder = std::env::temp_dir().join(format!("ragon programs R&D {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let marker = folder.join("marker");
        let run = |name: &str, body: &str, word: &str| {
            let script = folder.join(name);
            std::fs::write(&script, body).unwrap();
            given(&script).unwrap().arg(word).current_dir(&folder).output().unwrap()
        };
        let words = [
            "a&echo x>marker",
            "a & echo x>marker",
            r#"a"&echo x>marker"#,
            r#"a" & echo x>marker & ""#,
            r#"a\"&echo x>marker"#,
            "a|echo x>marker",
            "a^&echo x>marker",
            "%CMDCMDLINE:~-1%&echo x>marker",
        ];
        for word in words {
            for (name, body) in [("all.cmd", "@echo %*\r\n"), ("quoted.cmd", "@echo \"%~1\"\r\n")] {
                let said = run(name, body, word);
                assert!(said.status.success() && !marker.exists(), "{name} {word:?}: {said:?}");
            }
        }
        run("bare.cmd", "@echo %~1\r\n", words[0]);
        assert!(marker.exists(), "a second command would have been seen");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_own_programs_have_their_full_names_whatever_the_environment_says() {
        for given in [None, Some("Windows"), Some(r"\Windows"), Some("C:Windows"), Some("")] {
            assert_eq!(root_of(given.map(OsStr::new)), Path::new(r"C:\Windows"), "{given:?}");
        }
        assert_eq!(root_of(Some(OsStr::new(r"D:\Win"))), Path::new(r"D:\Win"));
        for given in [None, Some("cmd.exe"), Some(r"\tools\cmd.exe")] {
            assert_eq!(shell_of(given.map(OsStr::new)), system("cmd.exe"), "{given:?}");
        }
        assert!(powershell().is_file() && system("icacls.exe").is_file());
    }
}
