//! 通用 `{name}` 占位符模板渲染(纯函数单源,零依赖)。
//!
//! 模板以 `{name}` 命名占位符表达动态值;未知占位名保留原样(fail-open ——
//! 文案属展示层内容,渲染永不阻断响应);占位符名限 ASCII 标识符形态,
//! `{{`/`}}` 转义为字面花括号。典型消费方:错误文案定制(settings 键组)、
//! 邮件模板渲染。
//!
//! 本模块为**登记豁免件**(理由与复评触发线见内部设计记录):
//! 三条契约(未知占位保留 · 未闭合保留 · 双花括号取字面)是 minijinja 表达不出
//! 或语义相反的部分,而文案属展示层 —— 渲染失败必须回退原文,不得中断响应。
//!
//! (UNHEXQUADIUM_V1 TH-WP-06:本模块归 A 域纯原语 —— 同名旧模块中的
//! `openai_error_envelope` 是 OpenAI wire 语义,已迁
//! `hermes-core-ai-lexicon::message_template`。)

/// 顺序替换 `template` 中的 `{name}` 占位符。
///
/// * `vars` 同名后写覆盖先写(调用方自行保证唯一);
/// * 未闭合的 `{`、未知占位名、空占位 `{}` 均原样保留;
/// * `{{` / `}}` 输出字面 `{` / `}`。
pub fn render_message_template(template: &str, vars: &[(&str, &str)]) -> String {
    if vars.is_empty() && !template.contains('{') && !template.contains('}') {
        return template.to_string();
    }
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            // `{{` 转义
            '{' if chars.get(i + 1) == Some(&'{') => {
                out.push('{');
                i += 2;
            }
            '{' => {
                // 解析占位符名(ASCII 标识符形态,首字符须字母/下划线)
                let mut j = i + 1;
                let mut name = String::new();
                while let Some(&ch) = chars.get(j) {
                    if ch == '}' {
                        break;
                    }
                    if ch.is_ascii_alphanumeric() || ch == '_' {
                        name.push(ch);
                        j += 1;
                    } else {
                        // 非法字符:整段原样保留
                        name.clear();
                        break;
                    }
                }
                let valid_name = !name.is_empty()
                    && name
                        .chars()
                        .next()
                        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_');
                if valid_name && chars.get(j) == Some(&'}') {
                    match vars.iter().rev().find(|(k, _)| *k == name) {
                        Some((_, value)) => out.push_str(value),
                        None => {
                            // 未知占位名:保留 `{name}` 原样
                            out.push('{');
                            out.push_str(&name);
                            out.push('}');
                        }
                    }
                    i = j + 1;
                } else {
                    // 未闭合或空占位:原样输出 `{`
                    out.push('{');
                    i += 1;
                }
            }
            // `}}` 转义
            '}' if chars.get(i + 1) == Some(&'}') => {
                out.push('}');
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitutes_known_placeholders_in_order() {
        let out = render_message_template(
            "Model `{model}` is unavailable; retry after {seconds}s.",
            &[("model", "gpt-x"), ("seconds", "12")],
        );
        assert_eq!(out, "Model `gpt-x` is unavailable; retry after 12s.");
    }

    #[test]
    fn unknown_placeholder_kept_verbatim() {
        let out = render_message_template("hi {unknown} {model}", &[("model", "m")]);
        assert_eq!(out, "hi {unknown} m");
    }

    #[test]
    fn escapes_and_malformed_input_pass_through() {
        assert_eq!(render_message_template("{{a}}", &[]), "{a}");
        assert_eq!(render_message_template("a {", &[]), "a {");
        assert_eq!(render_message_template("a {}", &[]), "a {}");
        assert_eq!(render_message_template("a {9bad}", &[]), "a {9bad}");
        assert_eq!(render_message_template("no vars", &[]), "no vars");
    }

    #[test]
    fn duplicate_names_last_wins() {
        let out = render_message_template("{v}-{v}", &[("v", "1"), ("v", "2")]);
        assert_eq!(out, "2-2");
    }
}
