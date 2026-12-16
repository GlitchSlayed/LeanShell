//! Scoped COM initialization for dedicated workers, not OLE or WinRT.

use std::{marker::PhantomData, rc::Rc};
use windows::Win32::System::Com::{
    COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows::core::Result;

/// Keeps COM available until all thread-local interfaces are released.
/// The marker is zero-sized and prevents sending the guard to another thread.
///
/// ```compile_fail
/// use leanshell_platform_win::ComApartment;
/// fn require_send<T: Send>() {}
/// require_send::<ComApartment>();
/// ```
#[must_use = "keep the apartment alive until the worker's COM objects are dropped"]
pub struct ComApartment(PhantomData<Rc<()>>);

impl ComApartment {
    pub fn sta() -> Result<Self> {
        Self::enter(COINIT_APARTMENTTHREADED)
    }

    pub fn mta() -> Result<Self> {
        Self::enter(COINIT_MULTITHREADED)
    }

    fn enter(mode: COINIT) -> Result<Self> {
        // SAFETY: no reserved parameter, on the current thread. Both S_OK
        // and S_FALSE require a matching uninitialize; failure requires none.
        unsafe { CoInitializeEx(None, mode).ok()? };
        Ok(Self(PhantomData))
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: only a successful enter constructs a guard, which is neither
        // Send nor Clone, so this balances exactly one call on the same thread.
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::ComApartment;
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;

    #[test]
    fn successful_entries_balance_and_failed_entries_leave_the_owner_intact() {
        // A fresh thread avoids borrowing the test runner's apartment.
        std::thread::spawn(|| {
            let owner = ComApartment::mta().expect("first entry");
            let nested = ComApartment::mta().expect("nested entry");
            drop(nested);
            for _ in 0..2 {
                assert!(matches!(ComApartment::sta(), Err(error) if error.code() == RPC_E_CHANGED_MODE));
            }
            drop(owner);
            let _changed = ComApartment::sta().expect("no MTA entries should remain");
        })
        .join()
        .expect("dedicated apartment thread");
    }
}
