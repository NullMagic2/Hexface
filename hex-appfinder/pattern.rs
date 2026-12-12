//! Bounded regular expression matching for the two halves of a finder query.
//! States are sets of reachable input offsets. No recursive backtracking,
//! lookaround or backreferences. Unsupported syntax falls back to literal text.
#[derive(Debug)]
enum Atom {
    Char(char),
    Any,
    Start,
    End,
    Class(bool, Vec<(char, char)>),
    Group(Vec<Vec<Term>>),
    Word(bool),
    Digit(bool),
    Space(bool),
}
#[derive(Debug)]
struct Term {
    atom: Atom,
    min: usize,
    max: usize,
    fold: bool,
}

struct Parser {
    chars: std::iter::Peekable<std::vec::IntoIter<char>>,
    fold: bool,
}
impl Parser {
    fn next(&mut self) -> Option<char> {
        self.chars.next()
    }
    fn take(&mut self, c: char) -> bool {
        self.chars.next_if_eq(&c).is_some()
    }
    fn number(&mut self) -> Option<usize> {
        let mut n = String::new();
        while let Some(c) = self.chars.next_if(char::is_ascii_digit) {
            n.push(c);
        }
        n.parse().ok().filter(|x| *x <= 128)
    }
    fn group(&mut self, depth: u8) -> Option<Atom> {
        if depth > 8 {
            return None;
        }
        let mut variants = Vec::new();
        loop {
            let mut terms = vec![];
            while let Some(c) = self.chars.next_if(|c| !matches!(c, ')' | '|')) {
                let atom = match c {
                    '^' => Atom::Start,
                    '$' => Atom::End,
                    '.' => Atom::Any,
                    '(' => {
                        let inner = self.group(depth + 1)?;
                        if !self.take(')') {
                            return None;
                        }
                        inner
                    }
                    '[' => {
                        let not = self.take('^');
                        let mut pairs = vec![];
                        while !self.take(']') {
                            self.take('\\');
                            let first = self.next()?;
                            let last = if self.take('-') { self.next()? } else { first };
                            if last < first {
                                return None;
                            }
                            pairs.push((first, last));
                        }
                        if pairs.is_empty() {
                            return None;
                        }
                        Atom::Class(not, pairs)
                    }
                    '\\' => match self.next()? {
                        'd' => Atom::Digit(true),
                        'D' => Atom::Digit(false),
                        's' => Atom::Space(true),
                        'S' => Atom::Space(false),
                        'w' => Atom::Word(true),
                        'W' => Atom::Word(false),
                        x if x.is_ascii_alphanumeric() => return None,
                        x => Atom::Char(x),
                    },
                    '*' | '+' | '?' | '{' => return None,
                    x => Atom::Char(x),
                };
                let (min, max) = if self.take('*') {
                    (0, usize::MAX)
                } else if self.take('+') {
                    (1, usize::MAX)
                } else if self.take('?') {
                    (0, 1)
                } else if self.take('{') {
                    let n = self.number()?;
                    let m = if self.take(',') {
                        if self.chars.peek() == Some(&'}') {
                            usize::MAX
                        } else {
                            self.number()?
                        }
                    } else {
                        n
                    };
                    if !self.take('}') || m < n {
                        return None;
                    }
                    (n, m)
                } else {
                    (1, 1)
                };
                terms.push(Term {
                    atom,
                    min,
                    max,
                    fold: self.fold,
                });
            }
            variants.push(terms);
            if !self.take('|') {
                break;
            }
        }
        Some(Atom::Group(variants))
    }
    fn parse(s: &str, fold: bool) -> Option<Atom> {
        let mut p = Self {
            chars: s.chars().collect::<Vec<_>>().into_iter().peekable(),
            fold,
        };
        let a = p.group(0)?;
        p.next().is_none().then_some(a)
    }
}

pub struct Pattern(Atom, Atom);
impl Pattern {
    pub fn compile(a: &str, b: &str, fold: bool) -> Option<Self> {
        Some(Self(Parser::parse(a, false)?, Parser::parse(b, fold)?))
    }
    pub fn matches(&self, s: &str, budget: &mut usize) -> bool {
        if s.len() > 65536 {
            return false;
        }
        let chars: Vec<_> = s.chars().collect();
        let mut run = Run {
            chars: &chars,
            budget,
        };
        for start in 0..=chars.len() {
            let Some(end) = run
                .step(&self.0, start, false)
                .and_then(|v| v.into_iter().min())
            else {
                if *run.budget == 0 {
                    return false;
                }
                continue;
            };
            for i in end..=chars.len() {
                let Some(offsets) = run.step(&self.1, i, false) else {
                    return false;
                };
                if !offsets.is_empty() {
                    return true;
                }
            }
            return false;
        }
        false
    }
}
struct Run<'a> {
    chars: &'a [char],
    budget: &'a mut usize,
}
impl Run<'_> {
    fn step(&mut self, atom: &Atom, at: usize, fold: bool) -> Option<Vec<usize>> {
        *self.budget = self.budget.checked_sub(1)?;
        if let Atom::Group(variants) = atom {
            let mut result = Vec::new();
            for terms in variants {
                let mut positions = vec![at];
                for term in terms {
                    let mut next = if term.min == 0 {
                        positions.clone()
                    } else {
                        vec![]
                    };
                    for n in 1..=term.max.min(self.chars.len() + 1) {
                        let mut ends = Vec::new();
                        for i in &positions {
                            ends.extend(self.step(&term.atom, *i, term.fold)?);
                        }
                        ends.sort_unstable();
                        ends.dedup();
                        if n >= term.min {
                            next.extend_from_slice(&ends);
                        }
                        if ends.is_empty() || ends == positions {
                            break;
                        }
                        positions = ends;
                    }
                    next.sort_unstable();
                    next.dedup();
                    positions = next;
                    if positions.is_empty() {
                        break;
                    }
                }
                result.extend(positions);
            }
            return Some(result);
        }
        if matches!(atom, Atom::Start | Atom::End) {
            let ok = match atom {
                Atom::Start => at == 0,
                _ => at == self.chars.len(),
            };
            return Some(if ok { vec![at] } else { vec![] });
        }
        let Some(&c) = self.chars.get(at) else {
            return Some(vec![]);
        };
        let lower = |c: char| {
            if fold {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                c
            }
        };
        let ok = match atom {
            Atom::Char(x) => lower(c) == lower(*x),
            Atom::Any => true,
            Atom::Class(not, ranges) => {
                ranges
                    .iter()
                    .any(|&(a, b)| (lower(a)..=lower(b)).contains(&lower(c)))
                    != *not
            }
            Atom::Digit(yes) => c.is_numeric() == *yes,
            Atom::Word(yes) => (c == '_' || c.is_alphanumeric()) == *yes,
            Atom::Space(yes) => c.is_whitespace() == *yes,
            _ => false,
        };
        Some(if ok { vec![at + 1] } else { vec![] })
    }
}
