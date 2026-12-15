//! 拼音首字母：只做「汉字 -> 首字母」，用于让 `bj` 命中「背景噪声」。
//!
//! 不引拼音词典（那要 1MB+ 数据），改用 GB2312 一级字库的区位码顺序：
//! 一级字库按拼音排序、区位码连续，所以每个字只需一个首字母，整表约 35KB 源码、4 字节/字。

#[path = "pinyin_table.rs"]
mod table;

/// 单条内容最多索引多少个字符的拼音首字母（长文只索引前 1024 字）。
const MAX_INDEXED_CHARS: usize = 1024;

fn initial_of(c: char) -> Option<u8> {
    let cp = c as u32;
    match table::CODES.binary_search(&cp) {
        Ok(i) => Some(table::INITIALS[i]),
        Err(_) => None,
    }
}

/// 汉字取首字母，ASCII 字母数字转小写，其余（标点、空白、emoji）丢弃。
pub fn initials(text: &str) -> String {
    let mut out = String::with_capacity(64);
    for c in text.chars().take(MAX_INDEXED_CHARS) {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if let Some(b) = initial_of(c) {
            out.push(b as char);
        }
    }
    out
}

/// 查询词是否「看起来像拼音首字母」：全部是 ASCII 字母。
pub fn is_letter_query(q: &str) -> bool {
    !q.is_empty() && q.chars().all(|c| c.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::initials;

    #[test]
    fn cjk_initials() {
        assert_eq!(initials("背景噪声"), "bjzs");
        assert_eq!(initials("剪贴板"), "jtb");
        assert_eq!(initials("你好"), "nh");
        assert_eq!(initials("中文测试"), "zwcs");
    }

    #[test]
    fn mixed_and_punctuation() {
        assert_eq!(initials("SSH 密钥：abc"), "sshmyabc");
        assert_eq!(initials("   "), "");
    }
}
