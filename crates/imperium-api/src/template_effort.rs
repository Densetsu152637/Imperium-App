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
    /// test whose branch raises an exception (those in every such list, when it has several).
    /// `None` when it refuses none that way; its levels are then unknown, and any effort is
    /// sent as it is.
    pub fn declared(template: &str) -> Option<Self> {
        const VARIABLE: &str = "reasoning_effort";
        template
            .match_indices(VARIABLE)
            .filter_map(|(at, _)| refused_unless_listed(&template[at + VARIABLE.len()..]))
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

/// The strings of the list in `not in (...)`, when that is what `rest` starts with and the
/// branch it opens raises an exception; `None` for anything else, a list with something other
/// than plain strings included.
fn refused_unless_listed(rest: &str) -> Option<Vec<String>> {
    let rest = rest.trim_start().strip_prefix("not")?;
    let rest = rest.trim_start().strip_prefix("in")?.trim_start();
    let (inside, after) = rest
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .or_else(|| rest.strip_prefix('[')?.split_once(']'))?;
    if !branch_raises(after) {
        return None;
    }
    let items = inside.trim().trim_end_matches(',').split(',');
    items.map(|item| string_literal(item.trim())).collect()
}

/// Whether `raise_exception` stands before the next `elif`, `else` or `endif` tag of `rest`,
/// which starts inside the condition of an `if`.
fn branch_raises(mut rest: &str) -> bool {
    const RAISES: &str = "raise_exception";
    while let Some((before, tag)) = rest.split_once("{%") {
        if before.contains(RAISES) {
            return true;
        }
        let name = tag.trim_start_matches(['-', '+']).trim_start();
        if ["elif", "else", "endif"]
            .iter()
            .any(|end| name.starts_with(end))
        {
            return false;
        }
        rest = tag;
    }
    rest.contains(RAISES)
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
        let upper = TemplateEfforts::declared(&refusing("[ \"High\", \"Max\", ]"));
        assert_eq!(upper.unwrap().nearest("low"), Some("High"), "its spelling");
    }

    /// A template that raises an exception on an effort outside `list`.
    fn refusing(list: &str) -> String {
        format!(
            "{{%- if reasoning_effort not in {list} -%}}{{%- set said = 1 -%}}{{{{- raise_exception('no') -}}}}{{%- endif -%}}"
        )
    }

    #[test]
    fn an_effort_never_becomes_no_thinking() {
        let none = TemplateEfforts::declared(&refusing("('off', 'none', 'turbo')"));
        assert_eq!(none.unwrap().nearest("low"), None);
    }

    /// Lists that only choose what is written, as a template that takes any effort may have.
    const CHOOSING: [&str; 2] = [
        "{% if reasoning_effort not in ('none', 'off') %}<think>{% endif %}",
        "{% if reasoning_effort not in ('low', 'medium') %}Think hard{% else %}{{ raise_exception('elsewhere') }}{% endif %}",
    ];

    #[test]
    fn only_a_plain_list_whose_branch_raises_is_a_declaration() {
        for template in [
            "Reasoning: {{ reasoning_effort }}",
            "{% if reasoning_effort in ('high',) %}Think hard.{% endif %}",
            "",
            CHOOSING[0],
            CHOOSING[1],
            &refusing("efforts"),
            &refusing("('low', other)"),
            &refusing("('low'"),
        ] {
            assert_eq!(TemplateEfforts::declared(template), None, "{template}");
        }
    }

    #[test]
    fn a_choosing_list_beside_a_refusing_one_does_not_count() {
        let list = "('xhigh', 'high', 'low', 'off')";
        let mixed = [CHOOSING[0], &refusing(list), CHOOSING[1]].concat();
        let known = TemplateEfforts::declared(&mixed);
        assert_eq!(known, TemplateEfforts::declared(&refusing(list)));
        assert_eq!(known.unwrap().nearest("medium"), Some("high"));
        // A level has to pass every list that refuses.
        let both = [refusing("('low', 'high')"), refusing("('high',)")].concat();
        assert_eq!(
            TemplateEfforts::declared(&both),
            Some(TemplateEfforts(vec!["high".into()]))
        );
    }
}
