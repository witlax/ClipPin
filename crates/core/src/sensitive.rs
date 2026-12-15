//! 敏感内容识别：命中就不入库（CB-08）。
//!
//! 只做「高置信、低误报」的几类：私钥、云厂商密钥、JWT。宁可漏，不可错杀。

const PRIVATE_KEY: &str = "PRIVATE KEY";
const PEM_BEGIN: &str = "-----BEGIN";

/// 命中返回类别名（用于日志/托盘提示），未命中返回 None。
pub fn classify(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.contains(PEM_BEGIN) && trimmed.contains(PRIVATE_KEY) {
        return Some("私钥");
    }

    // 单行、无明显空白的短串才继续做密钥形态判断。
    let single_line = !trimmed.contains('\n') && trimmed.len() <= 4096;

    if single_line {
        if is_aws_key(trimmed) {
            return Some("AWS 密钥");
        }
        if is_jwt(trimmed) {
            return Some("JWT");
        }
        if is_common_token(trimmed) {
            return Some("访问令牌");
        }
    }
    None
}

fn is_aws_key(s: &str) -> bool {
    // AKIA / ASIA 开头的 20 位大写字母数字
    (s.starts_with("AKIA") || s.starts_with("ASIA"))
        && s.len() == 20
        && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

fn is_jwt(s: &str) -> bool {
    s.starts_with("eyJ") && s.len() > 60 && s.matches('.').count() == 2 && !s.contains(' ')
}

fn is_common_token(s: &str) -> bool {
    const PREFIXES: [&str; 6] = ["ghp_", "github_pat_", "sk-", "xoxb-", "AKIA", "glpat-"];
    for prefix in PREFIXES {
        if let Some(rest) = s.strip_prefix(prefix) {
            let body_ok = rest.len() >= 16
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if body_ok {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn detects_private_key() {
        let text = "-----BEGIN RSA PRIVATE KEY-----\nMIIE...\n-----END RSA PRIVATE KEY-----";
        assert_eq!(classify(text), Some("私钥"));
    }

    #[test]
    fn detects_aws() {
        assert_eq!(classify("AKIAIOSFODNN7EXAMPLE"), Some("AWS 密钥"));
    }

    #[test]
    fn detects_jwt() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        assert_eq!(classify(jwt), Some("JWT"));
    }

    #[test]
    fn keeps_normal_text() {
        assert_eq!(classify("hello world"), None);
        assert_eq!(classify("sk-short"), None);
    }
}
