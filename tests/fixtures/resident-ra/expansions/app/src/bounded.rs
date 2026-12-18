//! Wide and deep nested expansions, for the bounds on nested work: `wide!()` holds six nested
//! calls, and `deeper!()` recurses without end.

macro_rules! leaf {
    () => {
        1
    };
}

macro_rules! wide {
    () => {
        leaf!() + leaf!() + leaf!() + leaf!() + leaf!() + leaf!()
    };
}

macro_rules! deeper {
    () => {
        deeper!()
    };
}

pub fn wide_one() -> u32 {
    wide!()
}

pub fn deep_one() {
    deeper!();
}
