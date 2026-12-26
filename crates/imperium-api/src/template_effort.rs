//! The reasoning efforts a model's chat template takes. Some templates name the levels they
//! know and raise an exception on any other (Qwen4's knows `xhigh`, `high`, `low` and `off`,
//! and no `medium`), so an effort is settled against that list before it is sent.

/// The names of a chat template's efforts, as it declares them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateEfforts(Vec<String>);

/// The levels a request may be moved to, lowest first. A template's names for no thinking
/// (`off`, `none`) are left out: an effort never switches thinking off.
const SCALE: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

impl TemplateEfforts {
    /// The efforts `template` declares: the literal list of a `reasoning_effort not in (...)`
    /// test, by which it tells the levels it knows from the rest (those in every list, when it
    /// has several). `None` when it has no such test; its levels are then unknown, and any
    /// effort is sent as it is.
    pub fn declared(template: &str) -> Option<Self> {
        template
            .split("reasoning_effort")
            .skip(1)
            .filter_map(listed)
            .reduce(|known, more| known.into_iter().filter(|it| more.contains(it)).collect())
            .map(TemplateEfforts)
    }

    /// The effort to send where `effort` was asked for: itself when the template knows it, else
    /// the nearest level it knows, the higher of two that are as near. `None` when it knows no
    /// level: then none is sent, and the model thinks as its template has it.
    pub fn nearest<'a>(&'a self, effort: &'a str) -> Option<&'a str> {
        if self.0.iter().any(|known| known == effort) {
            return Some(effort);
        }
        let asked = rank(effort)?;
        self.0
            .iter()
            .filter_map(|known| Some((rank(known)?, known.as_str())))
            .min_by_key(|(at, _)| (at.abs_diff(asked), std::cmp::Reverse(*at)))
            .map(|(_, known)| known)
    }
}

fn rank(level: &str) -> Option<usize> {
    SCALE
        .iter()
        .position(|name| name.eq_ignore_ascii_case(level))
}

/// The strings of the list in `not in (...)`, when that is what `rest` starts with; `None` for
/// anything else, a list with something other than plain strings included.
fn listed(rest: &str) -> Option<Vec<String>> {
    let rest = rest.trim_start().strip_prefix("not")?;
    let rest = rest.trim_start().strip_prefix("in")?.trim_start();
    let (inside, _) = rest
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .or_else(|| rest.strip_prefix('[')?.split_once(']'))?;
    let items = inside.trim().trim_end_matches(',').split(',');
    items.map(|item| string_literal(item.trim())).collect()
}

fn string_literal(text: &str) -> Option<String> {
    ['\'', '"']
        .into_iter()
        .find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const QWEN4: &str = "{%- if reasoning_effort is not none and reasoning_effort not in ('xhigh', 'high', 'low', 'off') -%}\n    {{- raise_exception('Unexpected reasoning effort ' ~ reasoning_effort ~ '.') -}}\n{%- endif -%}";

    #[test]
    fn an_effort_the_template_does_not_know_becomes_the_nearest_it_does() {
        let qwen4 = TemplateEfforts::declared(QWEN4).unwrap();
        for (asked, sent) in [
            ("low", "low"),
            // As near to low as to high: the higher.
            ("medium", "high"),
            ("high", "high"),
            ("max", "xhigh"),
            ("minimal", "low"),
        ] {
            assert_eq!(qwen4.nearest(asked), Some(sent), "{asked}");
        }
        let upper = TemplateEfforts::declared("reasoning_effort not in [ \"High\", \"Max\", ]");
        assert_eq!(upper.unwrap().nearest("low"), Some("High"), "its spelling");
    }

    #[test]
    fn an_effort_never_becomes_no_thinking() {
        let none = TemplateEfforts::declared("reasoning_effort not in ('off', 'none', 'turbo')");
        assert_eq!(none.unwrap().nearest("low"), None);
    }

    #[test]
    fn only_a_plain_list_of_refused_levels_is_a_declaration() {
        for template in [
            "Reasoning: {{ reasoning_effort }}",
            "{% if reasoning_effort in ('high',) %}Think hard.{% endif %}",
            "{% if reasoning_effort not in efforts %}{% endif %}",
            "{% if reasoning_effort not in ('low', other) %}{% endif %}",
            "{% if reasoning_effort not in ('low'",
            "",
        ] {
            assert_eq!(TemplateEfforts::declared(template), None, "{template}");
        }
        let both = "reasoning_effort not in ('low', 'high') reasoning_effort not in ('high',)";
        assert_eq!(
            TemplateEfforts::declared(both),
            Some(TemplateEfforts(vec!["high".into()]))
        );
    }
}
