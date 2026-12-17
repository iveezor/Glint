use windows::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOEXW};

fn supported(major: u32, minor: u32, build: u32, product_type: u8) -> bool {
    // Desktop Windows 11 reports NT 10.0. Server editions use other product types.
    (major > 10 || (major == 10 && (minor > 0 || build >= 22000))) && product_type == 1
}

pub fn windows_11() -> bool {
    let mut v = OSVERSIONINFOEXW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOEXW>() as u32,
        ..Default::default()
    };
    // The embedded manifest declares the Windows 10/11 compatibility GUID.
    // GetVersionExW accepts the extended structure when the size field is set.
    if unsafe { GetVersionExW(std::ptr::addr_of_mut!(v).cast()) }.is_err() {
        return false;
    }
    supported(
        v.dwMajorVersion,
        v.dwMinorVersion,
        v.dwBuildNumber,
        v.wProductType,
    )
}

#[cfg(test)]
mod tests {
    use super::supported;

    #[test]
    fn windows_11_workstation_only() {
        assert!(supported(10, 0, 22000, 1));
        assert!(supported(10, 0, 26100, 1));
        assert!(supported(10, 1, 0, 1));
        assert!(supported(11, 0, 0, 1));
        assert!(!supported(11, 0, 0, 3));
        assert!(!supported(10, 0, 19045, 1));
        assert!(!supported(10, 0, 26100, 2));
        assert!(!supported(10, 0, 26100, 3));
        assert!(!supported(6, 3, 9600, 1));
    }
}
