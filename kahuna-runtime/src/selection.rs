//! The questions the standalone instrument asks on the command line.

use std::io::{self, BufRead, Write};

/// Lists `names` as a numbered menu and asks which one to use. Enter selects `default`, and so does a
/// closed input. An answer that is not a number of the list is asked again. Returns the index into `names`.
pub fn choose<R: BufRead, W: Write>(
  title: &str,
  names: &[String],
  default: usize,
  input: &mut R,
  output: &mut W,
) -> io::Result<usize> {
  let default = default.min(names.len().saturating_sub(1));
  show_menu(title, names, default, output)?;
  loop {
    write!(output, "Select 1-{} (Enter = {}): ", names.len(), default + 1)?;
    output.flush()?;

    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
      writeln!(output)?;
      return Ok(default);
    }
    match parse_choice(&line, names.len(), default) {
      Some(index) => return Ok(index),
      None => writeln!(output, "Please enter a number from 1 to {}.", names.len())?,
    }
  }
}

/// The index an answer stands for: empty is the default, a number from 1 to `count` is that entry.
fn parse_choice(answer: &str, count: usize, default: usize) -> Option<usize> {
  let answer = answer.trim();
  if answer.is_empty() {
    return Some(default);
  }
  let number: usize = answer.parse().ok()?;
  (1..=count).contains(&number).then(|| number - 1)
}

fn show_menu<W: Write>(title: &str, names: &[String], default: usize, output: &mut W) -> io::Result<()> {
  writeln!(output, "{title}:")?;
  for (index, name) in names.iter().enumerate() {
    let marker = if index == default { " (default)" } else { "" };
    writeln!(output, "  {}) {name}{marker}", index + 1)?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::io::Cursor;

  fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
  }

  fn ask(answers: &str, default: usize) -> (usize, String) {
    let mut output = Vec::new();
    let index = choose("Audio output", &names(&["A", "B", "C"]), default, &mut Cursor::new(answers.to_string()), &mut output).unwrap();
    (index, String::from_utf8(output).unwrap())
  }

  #[test]
  fn a_number_selects_that_entry() {
    assert_eq!(ask("2\n", 0).0, 1);
    assert_eq!(ask(" 3 \n", 0).0, 2);
  }

  #[test]
  fn enter_selects_the_default() {
    assert_eq!(ask("\n", 2).0, 2);
  }

  #[test]
  fn a_closed_input_selects_the_default() {
    assert_eq!(ask("", 1).0, 1);
  }

  #[test]
  fn invalid_answers_are_asked_again() {
    let (index, output) = ask("0\n4\nx\n-1\n2\n", 0);

    assert_eq!(index, 1);
    assert_eq!(output.matches("Please enter a number from 1 to 3.").count(), 4);
  }

  #[test]
  fn the_menu_numbers_the_entries_from_one_and_marks_the_default() {
    let (_, output) = ask("\n", 1);

    assert!(output.contains("Audio output:\n  1) A\n  2) B (default)\n  3) C\n"), "{output}");
  }

  #[test]
  fn a_default_beyond_the_list_falls_back_to_the_last_entry() {
    assert_eq!(ask("\n", 9).0, 2);
  }
}
