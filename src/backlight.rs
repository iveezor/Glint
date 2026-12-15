//! The internal panel's native WMI brightness provider. No global gamma
//! adjustments. External display settings stay available through Windows.
use std::ptr::null_mut;
use windows::{
    core::*,
    Win32::{
        Foundation::E_FAIL,
        System::{Com::*, Variant::VARIANT, Wmi::*},
    },
};

unsafe fn property(obj: &IWbemClassObject, name: PCWSTR) -> Result<VARIANT> {
    let mut v = VARIANT::default();
    obj.Get(name, 0, &mut v, None, None)?;
    Ok(v)
}
pub struct Backlight {
    services: IWbemServices,
}
impl Backlight {
    pub fn open() -> Result<Self> {
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let empty = BSTR::default();
            let services = locator.ConnectServer(
                &BSTR::from(r"ROOT\WMI"),
                &empty,
                &empty,
                &empty,
                0,
                &empty,
                None,
            )?;
            // The WMI provider needs the caller's existing security context.
            // Configure just this connection, leaving other COM users alone.
            const RPC_C_AUTHN_WINNT: u32 = 10;
            const RPC_C_AUTHZ_NONE: u32 = 0;
            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            Ok(Self { services })
        }
    }
    unsafe fn active(&self, query: &str) -> Result<IWbemClassObject> {
        let items = self.services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(query),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        let mut obj = [None];
        let mut count = 0;
        items.Next(1200, &mut obj, &mut count).ok()?;
        obj[0].take().ok_or_else(|| E_FAIL.into())
    }
    pub fn read(&self) -> Result<u8> {
        unsafe {
            let panel = self
                .active("SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active=TRUE")?;
            let n = u32::try_from(&property(&panel, w!("CurrentBrightness"))?)?;
            if n > 100 {
                return Err(E_FAIL.into());
            }
            Ok(n as u8)
        }
    }
    // Constructing the method's input object is side-effect free. This is
    // also exercised by the opt-in hardware test without executing a change.
    fn prepare(&self, level: u8) -> Result<(BSTR, IWbemClassObject)> {
        unsafe {
            let methods =
                self.active("SELECT * FROM WmiMonitorBrightnessMethods WHERE Active=TRUE")?;
            let path = BSTR::try_from(&property(&methods, w!("__PATH"))?)?;
            let mut class = None;
            self.services.GetObject(
                &BSTR::from("WmiMonitorBrightnessMethods"),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                Some(&mut class),
                None,
            )?;
            let mut args = None;
            class
                .ok_or(E_FAIL)?
                .GetMethod(w!("WmiSetBrightness"), 0, &mut args, null_mut())?;
            let input = args.ok_or(E_FAIL)?.SpawnInstance(0)?;
            input.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)?;
            input.Put(w!("Brightness"), 0, &VARIANT::from(level.min(100)), 0)?;
            Ok((path, input))
        }
    }
    pub fn set(&self, level: u8) -> Result<()> {
        unsafe {
            let (path, input) = self.prepare(level)?;
            let mut response = None;
            self.services.ExecMethod(
                &path,
                &BSTR::from("WmiSetBrightness"),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                &input,
                Some(&mut response),
                None,
            )?;
            let code = u32::try_from(&property(&response.ok_or(E_FAIL)?, w!("ReturnValue"))?)?;
            if code != 0 {
                return Err(E_FAIL.into());
            }
            Ok(())
        }
    }
    #[cfg(test)]
    pub fn validate(&self) -> Result<()> {
        let n = self.read()?;
        let (path, input) = self.prepare(n)?;
        assert!(!path.is_empty());
        let value = unsafe { u32::try_from(&property(&input, w!("Brightness"))?)? };
        assert_eq!(value, n as u32);
        Ok(())
    }
}
