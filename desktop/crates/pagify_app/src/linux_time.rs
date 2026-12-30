//! The clock on this person's wall, from the system's own time zone.

/// `when`, in seconds since 1970, here: year, month, day, hour, minute.
pub(crate) fn local(when: i64) -> Option<(i32, i32, i32, i32, i32)> {
    let mut here: libc::tm = unsafe { std::mem::zeroed() };
    // Safety: it only fills in what it is given.
    let read = unsafe { libc::localtime_r(&when, &mut here) };
    (!read.is_null()).then_some((here.tm_year + 1900, here.tm_mon + 1, here.tm_mday, here.tm_hour, here.tm_min))
}
