//! The wire code every method and wire type repeats.
//!
//! Every macro names `Method`, `Serialize`, `Deserialize` and `TS` as the calling file imports
//! them. A type goes inside parentheses as an ordinary item, so rustfmt still formats it.

/// A method's marker struct and its `Method` impl, written as
/// `pub Name("area.method"): Params => Result`. Keep that on one line: the test that writes
/// `snapshots/methods.txt` reads the wire name from it.
macro_rules! method {
    (
        $(#[$meta:meta])*
        $vis:vis $name:ident($wire:literal): $params:ty => $result:ty
    ) => {
        $(#[$meta])*
        #[derive(Debug)]
        $vis struct $name;

        impl Method for $name {
            const NAME: &'static str = $wire;
            type Params = $params;
            type Result = $result;
        }
    };
}

/// An exported wire type: the derives of every wire type, `extra` ones, and `ts(export)`. Use
/// one of the four macros below; a derive they do not cover goes on the item itself.
macro_rules! wire_item {
    ([$($extra:ident),*] $item:item) => {
        #[derive(Debug, Clone, PartialEq, $($extra,)* Serialize, Deserialize, TS)]
        #[ts(export)]
        $item
    };
}

/// An exported wire type that is `Eq`.
macro_rules! wire {
    ($item:item) => {
        wire_item!([Eq] $item);
    };
}

/// An exported wire type that is `Eq` and `Default`.
macro_rules! wire_default {
    ($item:item) => {
        wire_item!([Eq, Default] $item);
    };
}

/// An exported wire type that is `Eq` and `Copy`.
macro_rules! wire_copy {
    ($item:item) => {
        wire_item!([Eq, Copy] $item);
    };
}

/// An exported wire type that cannot be `Eq`, for the most part because it holds a float.
macro_rules! wire_float {
    ($item:item) => {
        wire_item!([] $item);
    };
}

#[cfg(test)]
mod tests {
    use crate::methods::Method;

    method!(
        /// A sample.
        pub(crate) Sample("sample.get"): u32 => String
    );

    #[test]
    fn method_macro_declares_the_marker_and_its_method() {
        assert_eq!(<Sample as Method>::NAME, "sample.get");
        let params: <Sample as Method>::Params = 3;
        let result: <Sample as Method>::Result = String::new();
        assert_eq!((params, result.as_str()), (3, ""));
        let marker = Sample;
        assert_eq!(format!("{marker:?}"), "Sample");
    }
}
