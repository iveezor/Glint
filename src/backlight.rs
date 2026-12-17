//! The internal panel's native WMI brightness provider. No global gamma
//! adjustments. External display settings stay available through Windows.
use std::{cell::RefCell, ptr::null_mut};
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
unsafe fn set_proxy<P: Param<IUnknown>>(proxy: P) -> Result<()> {
    // The WMI provider needs the caller's existing security context.
    // Configure just this connection, leaving other COM users alone.
    const RPC_C_AUTHN_WINNT: u32 = 10;
    const RPC_C_AUTHZ_NONE: u32 = 0;
    CoSetProxyBlanket(
        proxy,
        RPC_C_AUTHN_WINNT,
        RPC_C_AUTHZ_NONE,
        PCWSTR::null(),
        RPC_C_AUTHN_LEVEL_CALL,
        RPC_C_IMP_LEVEL_IMPERSONATE,
        None,
        EOAC_NONE,
    )
}
pub struct Backlight {
    services: IWbemServices,
    method: RefCell<Option<(BSTR, IWbemClassObject)>>,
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
            set_proxy(&services)?;
            Ok(Self {
                services,
                method: RefCell::new(None),
            })
        }
    }
    pub(crate) fn is_missing(err: &Error) -> bool {
        let code = err.code();
        code == HRESULT(WBEM_E_NOT_FOUND.0)
            || code == HRESULT(WBEM_E_NOT_SUPPORTED.0)
            || code == HRESULT(WBEM_E_INVALID_CLASS.0)
    }
    unsafe fn active(&self, query: &str) -> Result<IWbemClassObject> {
        let items = self.services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(query),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        set_proxy(&items)?;
        let mut obj = [None];
        let mut count = 0;
        let hr = items.Next(1200, &mut obj, &mut count);
        hr.ok()?;
        if hr.0 == WBEM_S_TIMEDOUT.0 {
            return Err(E_FAIL.into());
        }
        obj[0]
            .take()
            .ok_or_else(|| Error::from(HRESULT(WBEM_E_NOT_FOUND.0)))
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
            let mut slot = self.method.borrow_mut();
            if slot.is_none() {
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
                *slot = Some((path, args.ok_or(E_FAIL)?));
            }
            let (path, method_in) = slot.as_ref().unwrap();
            let input = method_in.SpawnInstance(0)?;
            input.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)?;
            input.Put(w!("Brightness"), 0, &VARIANT::from(level.min(100)), 0)?;
            Ok((path.clone(), input))
        }
    }
    unsafe fn exec_set(&self, level: u8) -> Result<()> {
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
        // WmiSetBrightness is a void WMI method: response is typically None or
        // lacks ReturnValue. Only fail if an explicit non-zero ReturnValue is set.
        if let Some(value) = response.and_then(|out| property(&out, w!("ReturnValue")).ok()) {
            let nonzero = u32::try_from(&value)
                .map(|code| code != 0)
                .or_else(|_| i32::try_from(&value).map(|code| code != 0))
                .unwrap_or(false);
            if nonzero {
                return Err(E_FAIL.into());
            }
        }
        Ok(())
    }
    pub fn set(&self, level: u8) -> Result<()> {
        unsafe {
            let was_cached = self.method.borrow().is_some();
            match self.exec_set(level) {
                Ok(()) => Ok(()),
                Err(_) if was_cached => {
                    *self.method.borrow_mut() = None;
                    self.exec_set(level)
                }
                Err(e) => {
                    *self.method.borrow_mut() = None;
                    Err(e)
                }
            }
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
