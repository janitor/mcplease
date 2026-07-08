use regex::Regex;

use crate::error::{McpleaseError, Result};

pub fn expand_secret_refs<E, O>(
    value: &str,
    context: &str,
    env_lookup: E,
    onepassword_lookup: O,
) -> Result<String>
where
    E: Fn(&str) -> Option<String>,
    O: Fn(&str) -> std::result::Result<String, String>,
{
    let expanded = expand_env_refs(value, context, env_lookup)?;
    expand_onepassword_refs(&expanded, context, onepassword_lookup)
}

pub fn expand_env_refs<F>(value: &str, context: &str, lookup: F) -> Result<String>
where
    F: Fn(&str) -> Option<String>,
{
    let pattern = Regex::new(r"\$\{([A-Z0-9_]+)\}").expect("valid env regex");
    let mut output = String::with_capacity(value.len());
    let mut last = 0;

    for captures in pattern.captures_iter(value) {
        let whole = captures.get(0).expect("whole match exists");
        let name = captures.get(1).expect("env name exists").as_str();
        output.push_str(&value[last..whole.start()]);
        let replacement = lookup(name).ok_or_else(|| McpleaseError::MissingEnv {
            name: name.to_string(),
            context: context.to_string(),
        })?;
        output.push_str(&replacement);
        last = whole.end();
    }

    output.push_str(&value[last..]);
    Ok(output)
}

pub fn expand_onepassword_refs<F>(value: &str, context: &str, lookup: F) -> Result<String>
where
    F: Fn(&str) -> std::result::Result<String, String>,
{
    let Some(start) = value.find("op://") else {
        return Ok(value.to_string());
    };

    let trailing_whitespace_start =
        value[start..].trim_end_matches(char::is_whitespace).len() + start;
    let reference = &value[start..trailing_whitespace_start];
    let replacement = lookup(reference).map_err(|message| {
        McpleaseError::InvalidConfig(format!(
            "failed to read 1Password reference for {context}: {message}"
        ))
    })?;

    let mut output = String::with_capacity(value.len() - reference.len() + replacement.len());
    output.push_str(&value[..start]);
    output.push_str(&replacement);
    output.push_str(&value[trailing_whitespace_start..]);
    Ok(output)
}
