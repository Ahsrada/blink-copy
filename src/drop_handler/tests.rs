use super::*;
use windows_sys::core::w;

#[test]
fn interface_identity_and_lifetime() {
    // COM may construct the object via either interface first.
    unsafe {
        assert_eq!(DllCanUnloadNow(), S_OK);
        let mut factory = null_mut();
        assert_eq!(DllGetClassObject(&CLASS, &FACTORY_ID, &mut factory), S_OK);
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        let f = &**factory.cast::<*const Factory>();
        let mut init = null_mut();
        assert_eq!((f.create)(factory, null_mut(), &INIT_ID, &mut init), S_OK);
        (f.base.Release)(factory);
        let i = &**init.cast::<*const Init>();
        let mut menu = null_mut();
        assert_eq!((i.base.QueryInterface)(init, &MENU_ID, &mut menu), S_OK);
        let m = &**menu.cast::<*const Menu>();
        let mut base = null_mut();
        assert_eq!(
            (m.base.QueryInterface)(menu, &IID_IUnknown, &mut base),
            S_OK
        );
        assert_eq!(base, init);
        assert_ne!(menu, init);
        assert_eq!(
            (m.invoke)(menu, &CMINVOKECOMMANDINFO::default()),
            E_INVALIDARG
        );
        (i.base.Release)(base);
        (i.base.Release)(init);
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        (m.base.Release)(menu);
        assert_eq!(DllCanUnloadNow(), S_OK);
    }
}

#[test]
fn only_enabled_transfer_can_become_our_verb() {
    for (default, flags, first, allowed) in [
        (1, 0, 31, true),
        (1, CMF_DEFAULTONLY, 31, false),
        (2, 0, 31, true),
        (4, 0, 31, false),
        (1, 0, 1, false),
        (1, 0, 2, false),
        (1, CMF_DONOTPICKDEFAULT, 31, false),
        (1, CMF_NOVERBS, 31, false),
    ] {
        unsafe {
            let m = CreatePopupMenu();
            assert!(!m.is_null());
            for id in [1, 2, 4] {
                assert_ne!(AppendMenuW(m, MF_STRING, id, w!("test")), 0);
            }
            assert_ne!(SetMenuDefaultItem(m, default, 0), 0);
            assert_eq!(offer(m, 0, first, 60, flags, default), allowed);
            assert_eq!(
                GetMenuDefaultItem(m, 0, 0),
                if allowed { first } else { default }
            );
            assert_eq!(GetMenuItemCount(m), if allowed { 4 } else { 3 });
            DestroyMenu(m);
        }
    }
}
