//! The words of a command line after the command's name: the arguments a command takes in order, its options with
//! a value (`--title T` or `--title=T`), and its flags (`--all`). A command names what it takes, and anything else
//! is refused with a hint at how to run it, so that a misspelt option never passes unnoticed.

use std::collections::{BTreeMap, BTreeSet};

use symbios_canvas_protocol::{Code, Failure, Id};

/// What a command takes, and how `canvas help` shows it.
pub struct Takes {
    /// The command's name: one word, or a group and a word, such as `board new`.
    pub name: &'static str,
    /// How to run it, for `canvas help` and for the hint of a failure.
    pub usage: &'static str,
    /// The arguments it needs, in order, as the usage names them. The last may end in `...`, such as `<hash>...`:
    /// then it takes one word or more; written in brackets, such as `[<name>...]`, it takes none or more.
    pub arguments: &'static [&'static str],
    /// The options it takes with a value, without their `--`.
    pub values: &'static [&'static str],
    /// The flags it takes, without their `--`.
    pub flags: &'static [&'static str],
}

/// The words read by what a command takes.
#[derive(Debug, Default, PartialEq)]
pub struct Words {
    arguments: Vec<String>,
    values: BTreeMap<&'static str, String>,
    flags: BTreeSet<&'static str>,
    help: bool,
}

impl Words {
    /// Reads `words` by what `takes` says. An option or flag the command does not take, an option without its value,
    /// an option or a flag given twice, and an argument too many or too few are each refused with
    /// [`Code::BadArguments`]. `-h` or `--help` where an option may stand asks for the command's help, whatever
    /// else the line holds ([`Words::asks_help`]). No argument begins with `-`: a word that does is an option. No id
    /// does, and a file whose name does is named `./-name`.
    pub fn read(takes: &Takes, words: &[String]) -> Result<Self, Failure> {
        let mut read = Self::default();
        let mut words = words.iter();
        while let Some(word) = words.next() {
            if word == "-h" || word == "--help" {
                return Ok(Self {
                    help: true,
                    ..Self::default()
                });
            }
            if !word.starts_with('-') {
                read.arguments.push(word.clone());
                continue;
            }
            let Some(option) = word.strip_prefix("--") else {
                return Err(refused(
                    takes,
                    format!("`{}` has no option `{word}`", takes.name),
                ));
            };
            let (name, inline) = match option.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (option, None),
            };
            if let Some(known) = takes.values.iter().find(|known| **known == name) {
                let value = match inline {
                    Some(value) => value.to_owned(),
                    None => words
                        .next()
                        .cloned()
                        .ok_or_else(|| refused(takes, format!("`--{name}` needs a value")))?,
                };
                if read.values.insert(known, value).is_some() {
                    return Err(refused(takes, format!("`--{name}` is given twice")));
                }
            } else if let Some(known) = takes.flags.iter().find(|known| **known == name) {
                if inline.is_some() {
                    return Err(refused(takes, format!("`--{name}` takes no value")));
                }
                if !read.flags.insert(known) {
                    return Err(refused(takes, format!("`--{name}` is given twice")));
                }
            } else {
                return Err(refused(
                    takes,
                    format!("`{}` has no option `--{name}`", takes.name),
                ));
            }
        }
        let takes_more = takes
            .arguments
            .last()
            .is_some_and(|last| last.trim_end_matches(']').ends_with("..."));
        if let Some(extra) = read
            .arguments
            .get(takes.arguments.len())
            .filter(|_| !takes_more)
        {
            return Err(refused(
                takes,
                if takes.arguments.is_empty() {
                    format!(
                        "`{}` takes no arguments, and was given `{extra}`",
                        takes.name
                    )
                } else {
                    format!(
                        "`{}` takes {}, and was given `{extra}` as well",
                        takes.name,
                        takes.arguments.join(" ")
                    )
                },
            ));
        }
        if let Some(missing) = takes
            .arguments
            .get(read.arguments.len())
            .filter(|missing| !missing.starts_with('['))
        {
            return Err(refused(takes, format!("`{}` needs {missing}", takes.name)));
        }
        Ok(read)
    }

    /// The `index`th argument, which [`Words::read`] made sure is there.
    pub fn argument(&self, index: usize) -> &str {
        self.arguments.get(index).map_or("", String::as_str)
    }

    /// The arguments from the `index`th on: the words of a last argument that takes more than one.
    pub fn arguments_from(&self, index: usize) -> &[String] {
        self.arguments.get(index..).unwrap_or_default()
    }

    /// The value of an option, when it was given.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// Whether a flag was given.
    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }

    /// Whether the line asks for the command's help, with `-h` or `--help`.
    pub fn asks_help(&self) -> bool {
        self.help
    }
}

/// A command line the command cannot take, with how to run it.
pub fn refused(takes: &Takes, message: String) -> Failure {
    Failure::new(
        Code::BadArguments,
        message,
        format!("run it as `{}`", takes.usage),
    )
}

/// `word` as an id, or a [`Code::BadId`] failure that says what it was meant to name.
pub fn id(what: &str, word: &str) -> Result<Id, Failure> {
    Id::new(word).map_err(|error| {
        let mut failure = Failure::from(error);
        failure.message = format!("the {what} `{word}` is not an id: {}", failure.message);
        failure
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GET: Takes = Takes {
        name: "board get",
        usage: "canvas board get <board> [--revision <n>]",
        arguments: &["<board>"],
        values: &["revision", "session"],
        flags: &["all"],
    };

    fn words(line: &[&str]) -> Vec<String> {
        line.iter().map(|word| (*word).to_owned()).collect()
    }

    fn refusal(line: &[&str]) -> Failure {
        Words::read(&GET, &words(line)).unwrap_err()
    }

    #[test]
    fn arguments_options_and_flags_are_read_in_any_order() {
        let read = Words::read(
            &GET,
            &words(&["--revision", "3", "plan", "--all", "--session=s1"]),
        )
        .unwrap();

        assert_eq!(read.argument(0), "plan");
        assert_eq!(read.value("revision"), Some("3"));
        assert_eq!(read.value("session"), Some("s1"));
        assert!(read.flag("all"));
        assert_eq!(read.value("title"), None);
    }

    #[test]
    fn what_a_command_does_not_take_is_refused_with_how_to_run_it() {
        for (line, says) in [
            (&["plan", "--title", "T"][..], "has no option `--title`"),
            (&["plan", "--revision"][..], "`--revision` needs a value"),
            (
                &["plan", "--revision", "1", "--revision", "2"][..],
                "given twice",
            ),
            (&["plan", "--all", "--all"][..], "`--all` is given twice"),
            (&["plan", "-r", "3"][..], "has no option `-r`"),
            (&["-plan"][..], "has no option `-plan`"),
            (&["plan", "--all=yes"][..], "takes no value"),
            (&["plan", "notes"][..], "was given `notes` as well"),
            (&[][..], "needs <board>"),
        ] {
            let failure = refusal(line);
            assert_eq!(failure.code, Code::BadArguments, "{line:?}");
            assert!(
                failure.message.contains(says),
                "{line:?}: {}",
                failure.message
            );
            assert!(failure.hint.contains(GET.usage), "{}", failure.hint);
        }
    }

    #[test]
    fn a_last_argument_that_ends_in_dots_takes_one_word_or_more() {
        const HAS: Takes = Takes {
            name: "content has",
            usage: "canvas content has <hash>...",
            arguments: &["<hash>..."],
            values: &[],
            flags: &[],
        };

        let read = Words::read(&HAS, &words(&["a", "b", "c"])).unwrap();
        let none = Words::read(&HAS, &[]).unwrap_err();

        assert_eq!(read.arguments_from(0), words(&["a", "b", "c"]));
        assert_eq!(read.arguments_from(3), Vec::<String>::new());
        assert!(none.message.contains("needs <hash>..."), "{}", none.message);
    }

    #[test]
    fn a_last_argument_in_brackets_takes_none_or_more() {
        const GET_STATE: Takes = Takes {
            name: "state get",
            usage: "canvas state get <board> [<name>...]",
            arguments: &["<board>", "[<name>...]"],
            values: &[],
            flags: &[],
        };

        let all = Words::read(&GET_STATE, &words(&["song"])).unwrap();
        let some = Words::read(&GET_STATE, &words(&["song", "bpm", "key"])).unwrap();
        let none = Words::read(&GET_STATE, &[]).unwrap_err();

        assert_eq!(all.arguments_from(1), Vec::<String>::new());
        assert_eq!(some.arguments_from(1), words(&["bpm", "key"]));
        assert!(none.message.contains("needs <board>"), "{}", none.message);
    }

    #[test]
    fn help_where_an_option_may_stand_asks_for_the_commands_help_and_as_a_value_is_a_value() {
        for line in [
            &["-h"][..],
            &["plan", "--help"],
            &["--revision", "3", "-h", "more", "--frob"],
        ] {
            let read = Words::read(&GET, &words(line)).unwrap();
            assert!(read.asks_help(), "{line:?}");
        }

        let read = Words::read(&GET, &words(&["plan", "--session", "-h"])).unwrap();

        assert!(!read.asks_help());
        assert_eq!(read.value("session"), Some("-h"));
    }

    #[test]
    fn a_name_that_is_not_an_id_says_what_it_was_meant_to_name() {
        let failure = id("board", "a/b").unwrap_err();

        assert_eq!(failure.code, Code::BadId);
        assert!(
            failure.message.starts_with("the board `a/b` is not an id"),
            "{}",
            failure.message
        );
        assert_eq!(id("board", "plan"), Ok(Id::new("plan").unwrap()));
    }
}
