//! The findings of a check, and the options that apply to some of the definitions of a project.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::positions::to_u32;

/// The default of the `dummy-variable-rgx` option.
pub(crate) const DEFAULT_DUMMY_VARIABLE_RGX: &str = r"^(_+|(_+[a-zA-Z0-9_]*[a-zA-Z0-9]+?))$";

/// Define `Framework`, with a variant for each framework and its name in the `frameworks` option, and
/// `Framework::ALL`, in the order given.
macro_rules! frameworks {
    ($($framework:ident => $name:literal,)*) => {
        /// A framework whose built-in rules can apply, by its name in the `frameworks` option.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
        pub(crate) enum Framework {
            $($framework,)*
        }

        impl Framework {
            /// Every framework, each enabled by default.
            pub(crate) const ALL: &[Framework] = &[$(Framework::$framework,)*];

            /// The name of the framework in the `frameworks` option.
            pub(crate) fn name(self) -> &'static str {
                match self {
                    $(Framework::$framework => $name,)*
                }
            }
        }
    };
}

frameworks! {
    Pytest => "pytest",
    Unittest => "unittest",
    Stdlib => "stdlib",
    Pydantic => "pydantic",
    Marshmallow => "marshmallow",
    Dataclasses => "dataclasses",
    Sqlalchemy => "sqlalchemy",
    Alembic => "alembic",
    Fastapi => "fastapi",
    Flask => "flask",
    FlaskRestful => "flask-restful",
    FlaskSqlalchemy => "flask-sqlalchemy",
    Sphinx => "sphinx",
    Django => "django",
    Drf => "rest-framework",
    Celery => "celery",
    Locust => "locust",
    FactoryBoy => "factory-boy",
    Click => "click",
    Typer => "typer",
    Cyclopts => "cyclopts",
    Strawberry => "strawberry",
    ZopeInterface => "zope-interface",
}

impl Framework {
    /// The framework of a name in the `frameworks` option.
    pub(crate) fn from_name(name: &str) -> Option<Framework> {
        Framework::ALL
            .iter()
            .copied()
            .find(|framework| framework.name() == name)
    }
}

/// The rule of a finding, by its code, which an ignore comment can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum Rule {
    UnusedFunction,
    UnusedClass,
    UnusedMethod,
    UnusedVariable,
    UnusedAttribute,
    UnusedModule,
    UnusedIgnoreComment,
    InvalidIgnoreComment,
    UnknownCode,
    RevealedUsage,
    InvalidSyntax,
    IoError,
    ImportNotFound,
}

impl Rule {
    /// Every rule.
    pub(crate) const ALL: [Rule; 13] = [
        Rule::UnusedFunction,
        Rule::UnusedClass,
        Rule::UnusedMethod,
        Rule::UnusedVariable,
        Rule::UnusedAttribute,
        Rule::UnusedModule,
        Rule::UnusedIgnoreComment,
        Rule::InvalidIgnoreComment,
        Rule::UnknownCode,
        Rule::RevealedUsage,
        Rule::InvalidSyntax,
        Rule::IoError,
        Rule::ImportNotFound,
    ];

    /// The code of the rule, such as `unused-function`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Rule::UnusedFunction => "unused-function",
            Rule::UnusedClass => "unused-class",
            Rule::UnusedMethod => "unused-method",
            Rule::UnusedVariable => "unused-variable",
            Rule::UnusedAttribute => "unused-attribute",
            Rule::UnusedModule => "unused-module",
            Rule::UnusedIgnoreComment => "unused-ignore-comment",
            Rule::InvalidIgnoreComment => "invalid-ignore-comment",
            Rule::UnknownCode => "ignore-comment-unknown-rule",
            Rule::RevealedUsage => "revealed-usage",
            Rule::InvalidSyntax => "invalid-syntax",
            Rule::IoError => "io-error",
            Rule::ImportNotFound => "import-not-found",
        }
    }

    /// The rule of a code, or None if no rule has it.
    pub(crate) fn from_name(code: &str) -> Option<Rule> {
        Rule::ALL.into_iter().find(|rule| rule.name() == code)
    }

    /// Whether the `rules` option can set the level of the rule. A revealed definition is always
    /// reported, so that the reveal comment is not left in the code.
    pub(crate) fn has_level(self) -> bool {
        self != Rule::RevealedUsage
    }

    /// The page of the documentation that explains the rule.
    pub(crate) fn url(self) -> String {
        format!("https://unref.readthedocs.io/en/latest/rules/#{self}")
    }

    /// Whether an ignore comment on the line of a finding of the rule ignores it. A revealed definition
    /// is always reported, and a file that is not read or does not parse has no comments.
    pub(crate) fn can_be_ignored(self) -> bool {
        !matches!(
            self,
            Rule::RevealedUsage | Rule::InvalidSyntax | Rule::IoError
        )
    }

    /// The level of the rule when the `rules` option does not set it.
    pub(crate) fn default_level(self) -> Level {
        match self {
            Rule::ImportNotFound => Level::Warn,
            _ => Level::Error,
        }
    }

    /// Whether a code that an ignore comment names is the code of a rule.
    pub(crate) fn is_known(code: &str) -> bool {
        Rule::from_name(code).is_some()
    }
}

/// What the findings of a rule do, as the `rules` option sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum Level {
    /// The findings are printed, and the command fails.
    Error,
    /// The findings are printed as warnings, and the command does not fail for them.
    Warn,
    /// The findings are not printed.
    Ignore,
}

impl Level {
    /// The level of a name in the `rules` option.
    pub(crate) fn from_name(name: &str) -> Option<Level> {
        match name {
            "error" => Some(Level::Error),
            "warn" => Some(Level::Warn),
            "ignore" => Some(Level::Ignore),
            _ => None,
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// An unused definition, a problem with an ignore comment, a revealed definition, or a file that cannot
/// be read or does not parse.
///
/// Its `Display` gives what the command prints, `path:line:column: code 'name'`, followed by the
/// detail and then by each note on a line of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Finding {
    /// The file of the finding.
    pub path: PathBuf,
    /// The line of the finding, starting at 1.
    pub line: u32,
    /// The column of the finding in characters, starting at 1.
    pub column: u32,
    /// The line where the finding ends, starting at 1.
    pub end_line: u32,
    /// The column just after the end of the finding, starting at 1. A finding
    /// that covers no text in particular, such as an unused module, ends where it starts.
    pub end_column: u32,
    /// The rule of the finding, shown by its code, such as `unused-function`.
    pub code: Rule,
    /// The name of the unused definition, or what is wrong.
    pub name: String,
    /// Whether the unused definition is reached only from other unused definitions, which are
    /// reported too. The command shows it only with `show-transitive`.
    pub transitive: bool,
    /// More about the finding, printed after its name, such as `is used by 2 reads:`.
    pub detail: String,
    /// Lines that follow the finding, each printed indented on its own line.
    pub notes: Vec<String>,
}

impl Finding {
    /// Make a finding that is not transitive and ends where it starts.
    pub(crate) fn new(path: PathBuf, line: u32, column: u32, code: Rule, name: String) -> Self {
        Self {
            path,
            line,
            column,
            end_line: line,
            end_column: column,
            code,
            name,
            transitive: false,
            detail: String::new(),
            notes: Vec::new(),
        }
    }

    /// Make the finding end at a line and a column, the column just after its last character.
    pub(crate) fn ending_at(self, end_line: u32, end_column: u32) -> Self {
        Self {
            end_line,
            end_column,
            ..self
        }
    }

    /// Make the finding cover a number of characters on its line.
    pub(crate) fn spanning(self, characters: usize) -> Self {
        let end_column = self.column.saturating_add(to_u32(characters));
        let end_line = self.line;
        self.ending_at(end_line, end_column)
    }
}

impl Finding {
    /// What the finding is, without its place: `code 'name'`, followed by the detail and then by each
    /// note on a line of its own.
    pub(crate) fn message(&self) -> String {
        let mut message = format!("{} '{}'", self.code, self.name);
        if !self.detail.is_empty() {
            message.push(' ');
            message.push_str(&self.detail);
        }
        for note in &self.notes {
            message.push_str("\n  ");
            message.push_str(note);
        }
        message
    }

    /// What the finding is as a sentence, as an editor shows it, such as `Function 'parse_date' is
    /// unused`, followed by each note on a line of its own. The code is left out, as editors show it
    /// apart from the message.
    pub(crate) fn sentence(&self) -> String {
        let name = &self.name;
        let mut sentence = match self.code {
            Rule::UnusedFunction => format!("Function '{name}' is unused"),
            Rule::UnusedClass => format!("Class '{name}' is unused"),
            Rule::UnusedMethod => format!("Method '{name}' is unused"),
            Rule::UnusedVariable => format!("Variable '{name}' is unused"),
            Rule::UnusedAttribute => format!("Attribute '{name}' is unused"),
            Rule::UnusedModule => format!("Module '{name}' is unused"),
            // The name is a code of the comment, or the whole comment when none of its codes is used.
            Rule::UnusedIgnoreComment => format!("'{name}' ignores nothing"),
            Rule::InvalidIgnoreComment => format!("Invalid ignore comment: {name}"),
            Rule::UnknownCode => format!("Unknown rule '{name}' in ignore comment"),
            Rule::ImportNotFound => {
                format!("Package '{name}' is not found in the Python environment")
            }
            Rule::IoError => format!("Cannot read the file: {name}"),
            // The name is what the parser reports, already a sentence.
            Rule::InvalidSyntax => name.clone(),
            // A revealed definition has a detail, such as `is used by 2 reads:`, and a problem with the
            // reveal comment is a description of it.
            Rule::RevealedUsage if !self.detail.is_empty() => format!("'{name}' {}", self.detail),
            Rule::RevealedUsage => capitalize(name),
        };
        for note in &self.notes {
            sentence.push_str("\n  ");
            sentence.push_str(note);
        }
        sentence
    }
}

/// A text with its first character in upper case.
fn capitalize(text: &str) -> String {
    let mut characters = text.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}: {}",
            self.path.display(),
            self.line,
            self.column,
            self.message()
        )
    }
}

/// Options that apply only to some of the definitions of a project, on top of those of the project.
///
/// An override needs at least one selector, and applies to what matches all of its selectors.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Override {
    /// Selects the definitions in these files and directories.
    pub paths: Vec<PathBuf>,
    /// Selects the definitions in subclasses of these classes, such as `ast.NodeVisitor`.
    pub base_classes: Vec<String>,
    /// Selects the definitions in classes with these decorators, such as `plugins.register`.
    pub class_decorators: Vec<String>,
    /// Selects the definitions in classes whose names match these patterns, such as `*Values`.
    pub class_names: Vec<String>,
    /// Names, as patterns, of the selected definitions that count as used.
    pub used_names: Vec<String>,
    /// Decorators that make the selected definitions they decorate count as used.
    pub used_decorators: Vec<String>,
}

/// Check whether a name matches a pattern of the shell, as Python's `fnmatch.fnmatchcase` does: `*`
/// matches anything, `?` any one character, `[seq]` any character in `seq` and `[!seq]` any other.
pub(crate) fn fnmatch(name: &str, pattern: &str) -> bool {
    // Most names and patterns are ASCII, whose bytes are its characters.
    if name.is_ascii() && pattern.is_ascii() {
        return fnmatch_characters(name.as_bytes(), pattern.as_bytes());
    }
    let name: Vec<char> = name.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    fnmatch_characters(&name, &pattern)
}

fn fnmatch_characters<T: Copy + PartialOrd + From<u8>>(name: &[T], pattern: &[T]) -> bool {
    let is = |character: T, ascii: u8| character == T::from(ascii);
    // The position in the pattern after the last `*`, and the position in the name that it matched up to.
    let mut star: Option<(usize, usize)> = None;
    let (mut n, mut p) = (0, 0);
    while n < name.len() {
        if p < pattern.len() {
            let character = pattern[p];
            if is(character, b'*') {
                star = Some((p + 1, n));
                p += 1;
                continue;
            } else if is(character, b'?') {
                n += 1;
                p += 1;
                continue;
            } else if is(character, b'[') {
                if let Some((matched, end)) = match_class(name[n], &pattern[p..]) {
                    if matched {
                        n += 1;
                        p += end;
                        continue;
                    }
                } else if is(name[n], b'[') {
                    // A `[` that does not open a class matches itself.
                    n += 1;
                    p += 1;
                    continue;
                }
            } else if character == name[n] {
                n += 1;
                p += 1;
                continue;
            }
        }
        match star {
            Some((after, matched)) => {
                p = after;
                n = matched + 1;
                star = Some((after, matched + 1));
            }
            None => return false,
        }
    }
    pattern[p..].iter().all(|&character| is(character, b'*'))
}

/// Match a character against a class that starts a pattern, such as `[a-z]`.
///
/// Returns whether it matches and the length of the class, or None if the `[` does not open a class.
fn match_class<T: Copy + PartialOrd + From<u8>>(
    character: T,
    pattern: &[T],
) -> Option<(bool, usize)> {
    let mut index = 1;
    let negated = pattern.get(index) == Some(&T::from(b'!'));
    if negated {
        index += 1;
    }
    // A `]` right after the opening is a character of the class.
    let start = index;
    while index < pattern.len() && (pattern[index] != T::from(b']') || index == start) {
        index += 1;
    }
    if index >= pattern.len() {
        return None;
    }
    let class = &pattern[start..index];
    let mut matched = false;
    let mut item = 0;
    while item < class.len() {
        if item + 2 < class.len() && class[item + 1] == T::from(b'-') {
            if class[item] <= character && character <= class[item + 2] {
                matched = true;
            }
            item += 3;
        } else {
            if class[item] == character {
                matched = true;
            }
            item += 1;
        }
    }
    Some((matched != negated, index + 1))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Finding, Rule, fnmatch};

    #[test]
    fn patterns() {
        assert!(fnmatch("test_one.py", "test_*.py"));
        assert!(fnmatch("one_test.py", "*_test.py"));
        assert!(!fnmatch("one.py", "test*.py"));
        assert!(fnmatch("handle", "hand?e"));
        assert!(fnmatch("visit_Name", "visit_[A-Z]*"));
        assert!(!fnmatch("visit_name", "visit_[!a-z]*"));
        assert!(fnmatch("a[b", "a[b"));
        assert!(fnmatch("", "*"));
        assert!(!fnmatch("abc", "a*d"));
        assert!(fnmatch("naïve", "na?ve"));
        assert!(fnmatch("naïve", "na[ï]*"));
        assert!(!fnmatch("naive", "na[!i]ve"));
        assert!(fnmatch("a]b", "a[]]b"));
        assert!(fnmatch("a-b", "a[a-c-]b") && fnmatch("abb", "a[a-c-]b"));
    }

    fn sentence(code: Rule, name: &str) -> String {
        Finding::new(PathBuf::from("main.py"), 1, 1, code, name.to_string()).sentence()
    }

    #[test]
    fn sentences() {
        assert_eq!(
            sentence(Rule::UnusedMethod, "reset"),
            "Method 'reset' is unused"
        );
        assert_eq!(
            sentence(Rule::UnusedIgnoreComment, "unused-class"),
            "'unused-class' ignores nothing"
        );
        assert_eq!(
            sentence(Rule::InvalidIgnoreComment, "expected a code"),
            "Invalid ignore comment: expected a code"
        );
        assert_eq!(
            sentence(Rule::UnknownCode, "bogus"),
            "Unknown rule 'bogus' in ignore comment"
        );
        assert_eq!(
            sentence(Rule::ImportNotFound, "rich"),
            "Package 'rich' is not found in the Python environment"
        );
        assert_eq!(
            sentence(Rule::RevealedUsage, "no definition on this line"),
            "No definition on this line"
        );
        // A revealed definition is its name, its detail and then its notes.
        let revealed = Finding {
            detail: "is used:".to_string(),
            notes: vec!["main.py:3:1  name 'used' in module code".to_string()],
            ..Finding::new(
                PathBuf::from("main.py"),
                1,
                5,
                Rule::RevealedUsage,
                "used".to_string(),
            )
        };
        assert_eq!(
            revealed.sentence(),
            "'used' is used:\n  main.py:3:1  name 'used' in module code"
        );
    }
}
