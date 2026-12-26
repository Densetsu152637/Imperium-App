//! The reasoning efforts a model's chat template takes. Some templates name the levels they
//! know and raise an exception on any other (Qwen4's knows `xhigh`, `high`, `low` and `off`,
//! and no `medium`), so an effort is settled against that list before it is sent.

/// The template variable that holds the effort.
const VARIABLE: &str = "reasoning_effort";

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
        template
            .match_indices(VARIABLE)
            .filter(|(at, _)| in_condition(&template[..*at]))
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

/// Whether what follows `before` stands in the condition of an `if` or `elif` tag.
fn in_condition(before: &str) -> bool {
    before
        .rsplit_once("{%")
        .is_some_and(|(_, tag)| !tag.contains("%}") && matches!(tag_name(tag), "if" | "elif"))
}

/// The first word of a tag, given from behind its `{%`.
fn tag_name(tag: &str) -> &str {
    let tag = tag.trim_start_matches(['-', '+']).trim_start();
    let end = tag.find(|c: char| !c.is_ascii_alphabetic());
    &tag[..end.unwrap_or(tag.len())]
}

/// Whether the branch raises an exception over the effort, given from inside the condition that
/// opens it to the end of the template. An `if` nested in it counts when its condition names the
/// effort too (Hy3's tells a missing effort from an unknown one before it raises); what another
/// one raises is about something else.
fn branch_raises(rest: &str) -> bool {
    const RAISES: &str = "raise_exception";
    let mut parts = rest.split("{%");
    if parts.next().is_some_and(|own| own.contains(RAISES)) {
        return true;
    }
    // The nested `if`s open here, and how many of them stand in one that does not count.
    let (mut open, mut ignored) = (0_usize, 0_usize);
    for part in parts {
        match tag_name(part) {
            "if" => {
                let condition = part.split_once("%}").map_or(part, |(tag, _)| tag);
                open += 1;
                if ignored > 0 || !condition.contains(VARIABLE) {
                    ignored += 1;
                }
            }
            "endif" | "elif" | "else" if open == 0 => return false,
            "endif" => {
                open -= 1;
                ignored = ignored.saturating_sub(1);
            }
            _ => {}
        }
        if ignored == 0 && part.contains(RAISES) {
            return true;
        }
    }
    false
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
    const CHOOSING: [&str; 5] = [
        "{% if reasoning_effort not in ('none', 'off') %}<think>{% endif %}",
        "{% if reasoning_effort not in ('low', 'medium') %}Think hard{% else %}{{ raise_exception('elsewhere') }}{% endif %}",
        "{% set thinking = reasoning_effort not in ('none', 'off') %}{% if not messages %}{{ raise_exception('No messages') }}{% endif %}",
        "{% if reasoning_effort not in ('none', 'off') %}{% if not messages %}{% if tools %}{% endif %}{{ raise_exception('No messages') }}{% endif %}<think>{% endif %}",
        "{% if reasoning_effort not in ('none', 'off') %}{% if not messages %}{{ raise_exception('No messages') }}{% endif %}<think>{% endif %}",
    ];

    #[test]
    fn only_a_plain_list_whose_branch_raises_is_a_declaration() {
        for template in [
            "Reasoning: {{ reasoning_effort }}",
            "{% if reasoning_effort in ('high',) %}Think hard.{% endif %}",
            "",
            CHOOSING[0],
            CHOOSING[1],
            CHOOSING[2],
            CHOOSING[3],
            CHOOSING[4],
            &refusing("efforts"),
            &refusing("('low', other)"),
            &refusing("('low'"),
        ] {
            assert_eq!(TemplateEfforts::declared(template), None, "{template}");
        }
    }

    /// The form of Hy3's template: the exception is raised in an `if` nested in the branch.
    #[test]
    fn a_refusal_nested_under_the_effort_counts() {
        let hy3 = "{%- if not reasoning_effort is defined %}{%- set reasoning_effort = 'no_think' %}{%- elif reasoning_effort not in ['high', 'low', 'no_think'] %}{%- if reasoning_effort is none %}{%- set missing = true %}{%- else %}{{- raise_exception('unknown: ' + reasoning_effort) }}{%- endif %}{%- endif %}";
        let known = TemplateEfforts::declared(hy3).unwrap();
        assert_eq!(known.nearest("medium"), Some("high"));
        // After an `if` about something else, the branch's own exception still counts.
        let after = "{% if reasoning_effort not in ('low',) %}{% if tools %}Tools.{% endif %}{{ raise_exception('no') }}{% endif %}";
        let known = TemplateEfforts::declared(after).unwrap();
        assert_eq!(known.nearest("high"), Some("low"));
    }

    #[test]
    fn a_choosing_list_beside_a_refusing_one_does_not_count() {
        let list = "('xhigh', 'high', 'low', 'off')";
        let mixed = [CHOOSING[0], &refusing(list), CHOOSING[1], CHOOSING[3]].concat();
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
