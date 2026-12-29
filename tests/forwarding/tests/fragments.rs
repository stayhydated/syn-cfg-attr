use forwarding::{check_expansion, check_recovery};

// Only rustc can supply the exact invisible groups produced by macro_rules!.
macro_rules! forward {
    ($value:expr) => {
        check_expansion! {
            #[item = $value]
            #[keep]
            #[cfg_attr(unix, item = $value, keep)]
        }
        check_expansion! {
            #[keep]
            #[cfg_attr($value, keep)]
        }
        check_recovery! {
            #[cfg_attr(unix, bad = $value +, keep)]
        }
    };
}

macro_rules! forward_with_visibility {
    ($value:expr, $vis:vis struct) => {
        check_expansion! {
            #[item = $value $vis]
            #[keep]
            #[cfg_attr(unix, item = $value $vis, keep)]
        }
        check_expansion! {
            #[item = $value $vis]
            #[cfg_attr(unix, item = $value $vis)]
        }
        check_expansion! {
            #[item = $value $vis]
            #[cfg_attr(unix, item = $value $vis,)]
        }
    };
}

forward_with_visibility!(42, struct);
forward!(42);
forward!(-1);
forward!(|a, b| a + b);
forward!(<T as Trait>::VALUE);

check_expansion! {
    #[good]
    #[n = |a, b| a > ::LOW]
    #[last]
    #[cfg_attr(x < y, good, n = |a, b| a > ::LOW, last)]
}
check_expansion! {
    #[keep]
    #[cfg_attr(Type<A, Item = T>::VALUE, keep)]
}
