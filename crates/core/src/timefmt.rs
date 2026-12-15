//! 极简时间格式化：只依赖 `SystemTime`，不引入 chrono。
//!
//! 截图文件名要 `20261214_115503` 这种格式，自己算一下比多一个依赖划算。

use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy)]
pub struct Parts {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Parts {
    /// 20261214
    pub fn date(&self) -> String {
        format!("{:04}{:02}{:02}", self.year, self.month, self.day)
    }

    /// 115503
    pub fn time(&self) -> String {
        format!("{:02}{:02}{:02}", self.hour, self.minute, self.second)
    }

    /// 2026-12-14
    pub fn iso_date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// 2026-12-14 11:55:03
    pub fn iso_minute(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute
        )
    }
}

pub fn now() -> Parts {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    from_unix(secs as i64)
}

pub fn from_unix(secs: i64) -> Parts {
    // 本地时区：Windows 上先按 UTC 算，再叠加系统时区偏移。
    let tz = local_offset_secs();
    let local = secs + tz as i64;
    let days = local.div_euclid(86_400);
    let rem = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Parts {
        year,
        month,
        day,
        hour: (rem / 3600) as u32,
        minute: ((rem % 3600) / 60) as u32,
        second: (rem % 60) as u32,
    }
}

/// 当前本地时区相对 UTC 的偏移（秒，东八区 = 28800）。
///
/// 用 Win32 的 `GetTimeZoneInformation` 拿 Bias + StandardBias，
/// 简单可靠，且不依赖 TZ 环境变量。
#[cfg(windows)]
unsafe fn local_offset_secs_win() -> i32 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    // windows-sys 只给了 TIME_ZONE_ID_INVALID，其余取值自己写。
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
    let mut info: TIME_ZONE_INFORMATION = std::mem::zeroed();
    let id = GetTimeZoneInformation(&mut info);
    // 这几个字段都是「分钟」，正数表示西半球，所以要取反。
    let bias = info.Bias
        + if id == TIME_ZONE_ID_DAYLIGHT {
            info.DaylightBias
        } else {
            info.StandardBias
        };
    -bias * 60
}

fn local_offset_secs() -> i32 {
    #[cfg(windows)]
    {
        unsafe { local_offset_secs_win() }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Howard Hinnant 的 days→civil 算法。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 2000-03-01
        assert_eq!(civil_from_days(11_017), (2000, 3, 1));
    }

    #[test]
    fn formats() {
        let p = Parts {
            year: 2026,
            month: 12,
            day: 14,
            hour: 11,
            minute: 55,
            second: 3,
        };
        assert_eq!(p.date(), "20261214");
        assert_eq!(p.time(), "115503");
        assert_eq!(p.iso_date(), "2026-12-14");
    }
}
