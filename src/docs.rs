//! Keep the docs in line with the commands, settings and each other.
use clap::{CommandFactory, Parser};
use fft_core::Config;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// Every Markdown file that users read, by its path in the repository.
fn pages() -> BTreeMap<PathBuf, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<PathBuf> = [
        "README.md",
        "SECURITY.md",
        "CHANGELOG.md",
        "examples/README.md",
        "skills/fft/SKILL.md",
        "skills/fft/references/maintenance.md",
        "skills/fft/references/source.md",
    ]
    .map(PathBuf::from)
    .into();
    for file in fs::read_dir(root.join("docs")).unwrap() {
        let name = PathBuf::from(file.unwrap().file_name());
        if name.extension().is_some_and(|e| e == "md") {
            files.push(Path::new("docs").join(name));
        }
    }
    assert!(files.len() > 10);
    files
        .into_iter()
        .map(|file| {
            let text = fs::read_to_string(root.join(&file)).unwrap();
            (file, text)
        })
        .collect()
}

/// Split a page into its code blocks, with their language, and the rest.
fn split(page: &str) -> (Vec<(&str, String)>, String) {
    let (mut blocks, mut prose) = (Vec::new(), String::new());
    let mut open = false;
    for line in page.lines() {
        if let Some(language) = line.trim_start().strip_prefix("```") {
            open = !open;
            if open {
                blocks.push((language.trim(), String::new()));
            }
            continue;
        }
        let out = match blocks.last_mut() {
            Some((_, block)) if open => block,
            _ => &mut prose,
        };
        out.push_str(line);
        out.push('\n');
    }
    assert!(!open, "unclosed code block");
    (blocks, prose)
}

fn inline_code(prose: &str) -> impl Iterator<Item = String> {
    let code = prose.split('`').skip(1).step_by(2);
    code.map(|code| code.replace('\n', " "))
}

/// The commands of a script as words. This knows quotes, comments and
/// redirections, and takes substitutions apart, which is enough for the docs.
fn commands(script: &str) -> Vec<Vec<String>> {
    let script = script.replace("\\\n", " ");
    let mut chars = script.chars().peekable();
    let (mut commands, mut words, mut word) = (vec![], vec![], None::<String>);
    let mut quote = None;
    while let Some(c) = chars.next() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_some() {
            word.get_or_insert_default().push(c);
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
            word.get_or_insert_default();
        } else if c == '#' && word.is_none() {
            while chars.next_if(|c| *c != '\n').is_some() {}
        } else if c.is_whitespace() || matches!(c, '|' | '&' | ';' | '(' | ')' | '<' | '>') {
            words.extend(word.take());
            match c {
                // Drop the file. It isn't an argument.
                '<' | '>' => {
                    while chars.next_if(|c| c.is_whitespace()).is_some() {}
                    while chars
                        .next_if(|c| !c.is_whitespace() && !matches!(c, ')' | ';'))
                        .is_some()
                    {}
                }
                '\n' | '|' | '&' | ';' | '(' | ')' => commands.push(std::mem::take(&mut words)),
                _ => (),
            }
        } else {
            word.get_or_insert_default().push(c);
        }
    }
    words.extend(word);
    commands.push(words);
    commands
}

/// The arguments for fft, if this runs it, also through Docker or Nix.
fn fft_arguments(words: &[String]) -> Option<&[String]> {
    let is_fft = |word: &String| word == "fft" || word.ends_with("/fft");
    // Maybe after variables, as in `A=b fft list`.
    let program = words.iter().position(|word| !word.contains('='))?;
    let start = match words[program].as_str() {
        "docker" => words.iter().rposition(is_fft)?,
        "nix" => {
            let is_flake = |word: &String| word.starts_with("github:buntec/food-for-thought");
            words.iter().position(is_flake)?
        }
        _ => Some(program).filter(|&i| is_fft(&words[i]))?,
    };
    let arguments = &words[start + 1..];
    let arguments = match arguments.first() {
        Some(first) if first == "--" => &arguments[1..],
        _ => arguments,
    };
    // As in `docker compose restart fft`.
    (start == program || !arguments.is_empty()).then_some(arguments)
}

/// The command and the options used, without looking at values, which can be placeholders.
fn check_names(arguments: &[String], used: &mut BTreeSet<String>) -> Result<(), String> {
    let root = super::Cli::command();
    let (mut command, mut path) = (&root, String::from("fft"));
    let mut words = arguments.iter().take_while(|word| *word != "--");
    while let Some(word) = words.next() {
        if let Some(option) = word.strip_prefix("--") {
            let (option, value) = match option.split_once('=') {
                Some((option, value)) => (option, Some(value)),
                None => (option, None),
            };
            if matches!(option, "help" | "version") {
                continue;
            }
            let find = |c: &clap::Command| {
                let mut arguments = c.get_arguments();
                let found = arguments.find(|a| a.get_long() == Some(option))?;
                Some(found.get_action().takes_values())
            };
            let takes_value = if let Some(takes_value) = find(&root) {
                used.insert(format!("fft --{option}"));
                takes_value
            } else if let Some(takes_value) = find(command) {
                used.insert(format!("{path} --{option}"));
                takes_value
            } else {
                return Err(format!("{path} has no --{option}"));
            };
            if takes_value && value.is_none() {
                words.next();
            }
        } else if let Some(found) = command.find_subcommand(word) {
            command = found;
            path = format!("{path} {word}");
            used.insert(path.clone());
        } else if command.has_subcommands() && !word.starts_with(['<', '-', '…']) {
            return Err(format!("{path} has no command {word}"));
        }
    }
    Ok(())
}

/// Zsh, the default on macOS, passes pasted comments on as arguments.
fn has_comment(line: &str) -> bool {
    line.trim_start().starts_with('#') || line.contains(" #")
}

#[test]
fn commands_can_be_pasted() {
    assert!(has_comment("fft refresh  # all") && !has_comment("a 'nixpkgs#lima'"));
    for (file, page) in pages() {
        for (language, block) in split(&page).0 {
            for line in block.lines().filter(|_| language == "sh") {
                assert!(!has_comment(line), "{}: {line}", file.display());
            }
        }
    }
}

#[test]
fn commands_in_the_docs_exist() {
    let mut count = 0;
    for (file, page) in pages() {
        let (blocks, prose) = split(&page);
        for (language, block) in blocks {
            if language != "sh" {
                continue;
            }
            for words in commands(&block) {
                let Some(arguments) = fft_arguments(&words) else {
                    continue;
                };
                count += 1;
                let words = [&["fft".into()], arguments].concat();
                if let Err(error) = super::Cli::try_parse_from(&words)
                    && error.use_stderr()
                {
                    panic!("{}: {}\n{error}", file.display(), words.join(" "));
                }
            }
        }
        for code in inline_code(&prose) {
            if !code.starts_with("fft ") {
                continue;
            }
            for words in commands(&code) {
                if let Some(arguments) = fft_arguments(&words) {
                    count += 1;
                    check_names(arguments, &mut BTreeSet::new())
                        .unwrap_or_else(|e| panic!("{}: `{code}`: {e}", file.display()));
                }
            }
        }
    }
    // Notice if the functions above stop finding them.
    assert!(count > 130, "only {count}");
}

#[test]
fn the_command_line_guide_is_complete() {
    fn collect(command: &clap::Command, path: &str, out: &mut BTreeSet<String>) {
        for argument in command.get_arguments() {
            if let Some(long) = argument.get_long()
                && !argument.is_hide_set()
            {
                out.insert(format!("{path} --{long}"));
            }
        }
        for inner in command.get_subcommands().filter(|c| !c.is_hide_set()) {
            let path = format!("{path} {}", inner.get_name());
            out.insert(path.clone());
            collect(inner, &path, out);
        }
    }
    let mut all = BTreeSet::new();
    collect(&super::Cli::command(), "fft", &mut all);

    let page = &pages()[Path::new("docs/cli.md")];
    let (blocks, prose) = split(page);
    let mut used = BTreeSet::new();
    let scripts = blocks.iter().filter(|(language, _)| *language == "sh");
    for script in scripts
        .map(|(_, block)| block.clone())
        .chain(inline_code(&prose))
    {
        for words in commands(&script) {
            if words.first().is_some_and(|word| word == "fft") {
                check_names(&words[1..], &mut used).unwrap();
            }
        }
    }
    // Prose names options on their own, under a heading for the command.
    let named: BTreeSet<_> = inline_code(&prose)
        .filter_map(|code| Some(code.strip_prefix("--")?.split(' ').next()?.to_owned()))
        .collect();
    let missing: Vec<_> = all
        .difference(&used)
        .filter(|name| {
            !name
                .rsplit_once(" --")
                .is_some_and(|(_, option)| named.contains(option))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "docs/cli.md doesn't mention {missing:?}"
    );
}

/// The options that some visible command has.
fn options(command: &clap::Command) -> BTreeSet<String> {
    let visible = command.get_arguments().filter(|a| !a.is_hide_set());
    let mut all: BTreeSet<_> = visible
        .filter_map(|a| Some(a.get_long()?.to_owned()))
        .collect();
    for inner in command.get_subcommands().filter(|c| !c.is_hide_set()) {
        all.extend(options(inner));
    }
    all
}

/// Options that prose names on their own, without the command.
fn unknown_options(prose: &str) -> Vec<String> {
    // clap adds the first two only when it parses. The others belong to tailscale and docker.
    const OTHERS: [&str; 4] = ["help", "version", "bg", "init"];
    let known = options(&super::Cli::command());
    inline_code(prose)
        .filter(|code| code.starts_with("--"))
        .flat_map(|code| commands(&code).concat())
        .filter_map(|word| Some(word.strip_prefix("--")?.split('=').next()?.to_owned()))
        .filter(|option| !option.is_empty())
        .filter(|option| !known.contains(option) && !OTHERS.contains(&option.as_str()))
        .collect()
}

#[test]
fn options_on_their_own_exist() {
    for (file, page) in pages() {
        let unknown = unknown_options(&split(&page).1);
        assert!(unknown.is_empty(), "{unknown:?} in {}", file.display());
    }
    let prose = "Use `--json` or `--bogus`, and `--item 'a --b' --wrong=1`, not `fft list`.";
    assert_eq!(unknown_options(prose), ["bogus", "wrong"]);
}

fn parse(config: &str) -> Result<Config, String> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, config).unwrap();
    Config::load(&file).map_err(|e| e.to_string())
}

#[test]
fn settings_match_the_code() {
    let pages = pages();
    for (file, page) in &pages {
        for (language, block) in split(page).0 {
            if language == "toml" {
                parse(&block).unwrap_or_else(|e| panic!("{}: {e}\n{block}", file.display()));
            }
        }
    }

    // Serde lists the known names when it finds another one.
    let known = |section: &str, prefix: &str| -> Vec<String> {
        let error = parse(&format!("{section}\nunknown = 1")).unwrap_err();
        let names = error.split_once("expected ").expect(&error).1;
        names
            .split('`')
            .skip(1)
            .step_by(2)
            .map(|name| format!("{prefix}{name}"))
            .collect()
    };
    let sections = [
        ("listeners", "[[listeners]]"),
        ("network", "[network]"),
        ("tailscale", "[tailscale]"),
    ];
    let mut settings: BTreeSet<_> = known("", "").into_iter().collect();
    for (name, section) in sections {
        assert!(settings.remove(name), "{name}");
        settings.extend(known(section, &format!("{name}.")));
    }
    assert!(settings.contains("port") && settings.contains("network.local_hosts"));

    let guide = &pages[Path::new("docs/configuration.md")];
    let table = guide.split("\n## Settings\n").nth(1).unwrap();
    let rows = table
        .lines()
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'));
    let documented: BTreeSet<String> = rows
        .filter_map(|row| Some(row.strip_prefix("| `")?.split_once('`')?.0.into()))
        .collect();
    assert_eq!(documented, settings, "the table in docs/configuration.md");
    let Config {
        port, log_level, ..
    } = Config::default();
    for row in [
        format!("| `port` | `{port}` |"),
        format!("| `log_level` | `\"{log_level}\"` |"),
    ] {
        assert!(table.contains(&row), "{row}");
    }
}

/// The complete names of fft's variables in a text.
fn variables(text: &str) -> BTreeSet<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|name| name.starts_with("FFT_"))
        .collect()
}

#[test]
fn variables_are_compared_as_a_whole() {
    let found = variables("`FFT_DATA`, $FFT_DATA_DIR and FFT_PORT2=x");
    assert_eq!(found, ["FFT_DATA", "FFT_DATA_DIR", "FFT_PORT2"].into());
}

#[test]
fn environment_variables_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let read = |file: &str| fs::read_to_string(root.join(file)).unwrap();
    let code = [
        "src/main.rs",
        "src/tailscale.rs",
        "build.rs",
        "justfile",
        "docker/compose.yaml",
    ]
    .map(read);
    for (file, page) in pages() {
        for name in variables(&page) {
            assert!(
                code.iter().any(|code| variables(code).contains(name)),
                "{name} in {}",
                file.display()
            );
        }
    }
}

/// As GitHub makes them.
fn anchors(page: &str) -> BTreeSet<String> {
    let mut seen = BTreeMap::new();
    let prose = split(page).1;
    let headings = prose
        .lines()
        .filter(|line| line.trim_start_matches('#').starts_with(' ') && line.starts_with('#'));
    headings
        .map(|line| {
            let slug: String = line
                .trim_start_matches('#')
                .trim()
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect();
            let count = seen
                .entry(slug.clone())
                .and_modify(|n| *n += 1)
                .or_insert(0);
            if *count == 0 {
                slug
            } else {
                format!("{slug}-{count}")
            }
        })
        .collect()
}

#[test]
fn links_lead_somewhere() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let pages = pages();
    let mut count = 0;
    for (file, page) in &pages {
        let prose = split(page).1;
        let links = prose
            .split("](")
            .skip(1)
            .filter_map(|rest| rest.split(')').next());
        let images = prose
            .split("src=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next());
        for link in links.chain(images) {
            if link.contains(':') {
                continue;
            }
            count += 1;
            let (path, anchor) = link.split_once('#').unwrap_or((link, ""));
            let target = if path.is_empty() {
                file.clone()
            } else {
                // Resolve .. by hand to find the page again.
                let mut target = file.parent().unwrap().to_owned();
                for part in path.split('/') {
                    if part == ".." {
                        assert!(target.pop(), "{link} in {}", file.display());
                    } else {
                        target.push(part);
                    }
                }
                target
            };
            assert!(root.join(&target).exists(), "{link} in {}", file.display());
            if !anchor.is_empty() {
                let page = pages.get(&target).expect(link);
                assert!(
                    anchors(page).contains(anchor),
                    "{link} in {}",
                    file.display()
                );
            }
        }
    }
    assert!(count > 100, "only {count}");
}

#[test]
fn scripts_are_taken_apart() {
    let script = "a=$(fft config) && cd x; fft list --json > out.json # fft nope\n\
                  docker compose exec fft /opt/fft/fft search 'a b' \\\n  --date\n\
                  docker compose restart fft\nnix run github:buntec/food-for-thought -- serve\nfft";
    let found: Vec<_> = commands(script)
        .iter()
        .filter_map(|words| Some(fft_arguments(words)?.join("_")))
        .collect();
    assert_eq!(
        found,
        ["config", "list_--json", "search_a b_--date", "serve", ""]
    );
}
