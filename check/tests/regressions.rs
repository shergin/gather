//! Cases worth keeping, as the bytes that make them. Each was found by the checker against an
//! engine with a mistake in it, and shrunk. The bytes mean what the generator makes of them: a
//! change to how a model or a rendering is read turns them into other cases, which are still
//! valid ones. To see a case: `cargo run -p gather-check -- --bytes HEX`.

use gather_check::choices::from_hex;
use gather_check::runner::{check, describe};

/// The bytes, and the mistake that the case caught.
const CASES: &[(&str, &str)] = &[
    ("0d00000000000101000000000000f1", "a field was emitted at every included occurrence, not only at the first"),
    ("140000026f00000e000601009c0000000000000001b0", "a violation in an item left half of the item in the response"),
    ("1200000201000042000096009c000000000001fc", "a violation in a nested list of leaves left half of the list in the response"),
    ("270000000001001200000000000000000000000000000000e2000000000000000000000000000000fd000000000000000000000000000000000000ef", "a field that failed after writing a list had the list's last item in its path"),
    ("26000000000000030006000005000000000000000000000000000000000000000000000000fa01c4", "a control character in a key was not escaped"),
    ("100000000002000e000000000000000000f4", "2147483648 was written as an Int"),
    ("1500000000000001000600000100060000010036000003000000030000000000000000001a010000000000011a01000000000001", "of several tasks woken together only the first was polled"),
    ("1000000000000001000600000100360000460000007f0000000000000000000000000000001a5c00000002", "a future that waited a second time could not be woken"),
    ("370000000000000e00060300000009003600000000000000000000000000000000000000000000000000000000000000000000000000000003000000020001100000000000000000000000000000800200000001", "a request polled with a new waker woke the old one"),
    ("1b0000000000000e0006030000000100360000000000000000000000030000003f0000000000000000001ae000000001", "with some rows ready at once, later results went to other rows"),
    ("1f000000000000010006000003000600000e0000000000000000000000360000ce000000070000000000000000001a", "the rows of a frame were not in the order in which they arrived"),
    ("250000000000000100060000030000000000000000060000a70036000000000000000600000001000000020000000000000000000000000000000000000000000000000080002c", "an object yielded by value into a frame was never dropped"),
    ("1400000000000101000600000e0000000000000000e20000000200000000000000000080", "a pure field above an effect ran though it was excluded"),
];

#[test]
fn kept_cases_pass() {
    for (hex, caught) in CASES {
        let bytes = from_hex(hex).expect("the bytes are pairs of hexadecimal digits");
        assert!(check(&bytes).is_ok(), "{caught}\n{}", describe(&bytes));
    }
}
