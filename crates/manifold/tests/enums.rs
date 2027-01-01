//! Fields of enums, resolved by functions that return the name of a value.

mod common;

use common::{Pause, check, run};
use manifold::*;

struct Root {
    cars: Vec<Car>,
}

struct Car {
    color: &'static str,
}

/// Runs `{ cars { v } }` over cars of the colors `RED`, `PINK` and `BLUE`, where `field` adds `v`.
/// It is given the type of the enum `Color`, which has no `PINK`.
fn cars(field: impl FnOnce(&mut OperationBuilder, At<Car>, Ty)) -> Response {
    let mut b = Operation::builder();
    let (query, car) = (b.position::<Root>(), b.position::<Car>());
    let color = b.enumeration("Color", ["RED", "GREEN", "BLUE"]);
    b.field(query, "cars", car.list(), by_ref(|root: &Root| &root.cars));
    field(&mut b, car, color);
    let response = run(&b.build(), query, &Root { cars: ["RED", "PINK", "BLUE"].map(|color| Car { color }).into() });
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Mistake), "{:?}", response.errors);
    response
}

/// Checks a form of result from a pure resolver, from an `async` one and from a batch.
macro_rules! form {
    ($out:ty, |$car:ident| $value:expr, $wrap:expr, $data:expr, $errors:expr) => {{
        // Not every form names the lifetime.
        #![allow(clippy::needless_lifetimes)]
        fn pure<'a>($car: &'a Car) -> $out {
            $value
        }
        async fn each<'a>(car: &'a Car) -> $out {
            Pause(2).await;
            pure(car)
        }
        async fn batch<'a>(cars: Vec<&'a Car>) -> Vec<$out> {
            cars.into_iter().map(pure).collect()
        }
        let wrap: fn(Ty) -> Ty = $wrap;
        let errors: &[&str] = &$errors;
        check(&cars(|b, car, color| _ = b.field(car, "v", wrap(color), pure)), $data, errors);
        check(&cars(|b, car, color| _ = b.field(car, "v", wrap(color), each)), $data, errors);
        check(&cars(|b, car, color| _ = b.field(car, "v", wrap(color), batch)), $data, errors);
    }};
}

const PINK: &str = r#"the resolver returned `PINK`, and `Color` has no such value @ ["cars",1,"v"]"#;
const COLORS: &str = r#"{"cars":[{"v":"RED"},{"v":null},{"v":"BLUE"}]}"#;

#[test]
fn a_resolver_returns_the_name_as_a_string() {
    form!(&'a str, |car| car.color, |ty| ty, COLORS, [PINK]);
    form!(String, |car| car.color.to_owned(), |ty| ty, COLORS, [PINK]);
    form!(Result<&'static str, String>, |car| Ok(car.color), |ty| ty, COLORS, [PINK]);
}

#[test]
fn a_wrong_name_at_a_non_null_field_takes_the_object() {
    let data = r#"{"cars":[{"v":"RED"},null,{"v":"BLUE"}]}"#;
    form!(&'a str, |car| car.color, Ty::non_null, data, [PINK]);
    form!(String, |car| car.color.to_owned(), Ty::non_null, data, [PINK]);
}

#[test]
fn a_resolver_returns_no_value() {
    let data = r#"{"cars":[{"v":null},{"v":null},{"v":"BLUE"}]}"#;
    form!(Option<&'a str>, |car| (car.color != "RED").then_some(car.color), |ty| ty, data, [PINK]);
    form!(Option<String>, |car| (car.color != "RED").then(|| car.color.to_owned()), |ty| ty, data, [PINK]);
}

#[test]
fn a_resolver_returns_a_list_of_names() {
    let item = r#"the resolver returned `PINK`, and `Color` has no such value @ ["cars",1,"v",1]"#;
    let nullable = r#"{"cars":[{"v":["GREEN","RED"]},{"v":["GREEN",null]},{"v":["GREEN","BLUE"]}]}"#;
    let strict = r#"{"cars":[{"v":["GREEN","RED"]},{"v":null},{"v":["GREEN","BLUE"]}]}"#;
    form!(Vec<&'a str>, |car| vec!["GREEN", car.color], Ty::list, nullable, [item]);
    form!(Vec<String>, |car| vec!["GREEN".to_owned(), car.color.to_owned()], Ty::list, nullable, [item]);
    form!(Vec<&'a str>, |car| vec!["GREEN", car.color], |ty| ty.non_null().list(), strict, [item]);
    let absent = r#"{"cars":[{"v":[null,"RED"]},{"v":[null,null]},{"v":[null,"BLUE"]}]}"#;
    form!(Vec<Option<&'a str>>, |car| vec![None, Some(car.color)], Ty::list, absent, [item]);
}

#[test]
fn a_resolver_that_returns_no_string_is_mistaken() {
    let data = r#"{"cars":[{"v":null},{"v":null},{"v":null}]}"#;
    let errors = |what: &str, ty: &str| [0, 1, 2].map(|car| format!(r#"the resolver returned {what} where the field is declared as `{ty}` @ ["cars",{car},"v"]"#));
    let errors = [errors("an integer", "Color"), errors("a boolean", "Color"), errors("a string", "[Color!]")];
    let [integer, boolean, string] = errors.each_ref().map(|errors| errors.each_ref().map(String::as_str));
    form!(i64, |car| car.color.len() as i64, |ty| ty, data, integer);
    form!(bool, |car| car.color.is_empty(), |ty| ty, data, boolean);
    form!(&'a str, |car| car.color, |ty| ty.non_null().list(), data, string);
}

/// Each call declares one more enum, and a field is held to the names of its own.
#[test]
fn an_operation_has_several_enums() {
    let response = cars(|b, car, color| {
        let mood = b.enumeration("Mood", ["CALM".to_owned(), "PINK".to_owned()].iter().map(String::as_str));
        b.field(car, "color", color, |car: &Car| car.color);
        b.field(car, "mood", mood, |car: &Car| car.color);
    });
    let data = r#"{"cars":[{"color":"RED","mood":null},{"color":null,"mood":"PINK"},{"color":"BLUE","mood":null}]}"#;
    let errors = [
        r#"the resolver returned `RED`, and `Mood` has no such value @ ["cars",0,"mood"]"#,
        r#"the resolver returned `PINK`, and `Color` has no such value @ ["cars",1,"color"]"#,
        r#"the resolver returned `BLUE`, and `Mood` has no such value @ ["cars",2,"mood"]"#,
    ];
    check(&response, data, &errors);
}

#[test]
fn an_operation_prints_the_names_of_its_enums() {
    let mut b = Operation::builder();
    let car = b.position::<Car>();
    let color = b.enumeration("Color", ["RED"]);
    b.field(car, "v", color.non_null().list(), |car: &Car| vec![car.color]);
    assert!(b.build().plan().to_string().contains("v: [Color!]"));
}

#[test]
#[should_panic(expected = "a plan declares at most 8192 enumerations")]
fn one_enum_more_than_an_operation_may_have_panics() {
    let mut b = Operation::builder();
    for _ in 0..=Plan::MAX_ENUMERATIONS {
        b.enumeration("One", ["ONE"]);
    }
}
