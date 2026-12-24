//! Where a program is installed, so its sandbox can read it and nobody has to list folders by hand.

use std::{
    ffi::OsStr,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

/// The folders and files a program needs, or `None` if it isn't on `path`.
pub fn places(program: &str, path: &str) -> Option<Vec<PathBuf>> {
    let mut folders = std::env::split_paths(path);
    let found = if program.contains('/') {
        PathBuf::from(program)
    } else {
        folders.find_map(|folder| Some(folder.join(program)).filter(|file| file.is_file()))?
    };
    let real = found.canonicalize().ok()?;
    let mut places = vec![found, home(&real)];
    // A script needs the program that runs it too.
    if let Some(runs) = interpreter(&real).filter(|runs| runs != program) {
        places.extend(self::places(&runs, path)?);
    }
    Some(places)
}

/// What belongs to a program: all packages around an npm one, else only the file.
/// The folder it is in may hold anything, up to somebody's whole home.
fn home(real: &Path) -> PathBuf {
    let packages = |folder: &&Path| folder.file_name() == Some(OsStr::new("node_modules"));
    real.ancestors().filter(packages).last().unwrap_or(real).to_owned()
}

/// `node` for a file that starts with `#!/usr/bin/env node`.
fn interpreter(script: &Path) -> Option<String> {
    let mut line = String::new();
    let start = File::open(script).ok()?.take(256);
    BufReader::new(start).read_line(&mut line).ok()?;
    let mut words = line.strip_prefix("#!")?.split_whitespace();
    let first = words.next()?;
    let named = words
        .find(|word| !word.starts_with('-'))
        .filter(|_| first.ends_with("/env"));
    Some(named.unwrap_or(first).to_owned())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

    #[test]
    fn an_installed_agent_that_its_sandbox_can_not_read_or_that_opens_the_whole_home() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (bin, package) = (root.join("bin"), root.join("lib/node_modules/@x/agent/dist"));
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("index.js"), "#!/usr/bin/env node\n").unwrap();
        fs::write(bin.join("node"), [0xcf, 0xfa]).unwrap();
        symlink(package.join("index.js"), bin.join("agent")).unwrap();

        let path = format!("/nowhere:{}", bin.display());
        let node = bin.join("node");
        let wanted = [bin.join("agent"), root.join("lib/node_modules"), node.clone(), node];
        assert_eq!(places("agent", &path).unwrap(), wanted);
        assert_eq!(places("other", &path), None);
    }
}
