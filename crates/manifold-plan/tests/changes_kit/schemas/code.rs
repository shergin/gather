//! Random code for a schema. The code is an outline as well: the one of the schema, after edits of
//! which each is known to leave code that fits, or to leave so many things in which it does not.

use manifold_schema::{Document, Value};
use manifold_syntax::Definition;

use super::*;

/// A schema that code is held to.
pub struct File {
    pub outline: Outline,
    pub schema: Schema,
}

/// What a server's code says of itself, what it says to be missing, and what it says of the directives
/// of the schema.
#[derive(Clone)]
pub struct Code {
    pub outline: Outline,
    pub missing: Vec<String>,
    /// By the names of the directives. One that is missing is there by its name, `@own`.
    pub behind: Vec<(String, Behind)>,
}

/// What code says to be behind a directive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Behind {
    /// Nothing, and that is known.
    Ignored,
    /// A rule, for whatever it is applied to.
    Rule,
    /// Rules for these object types, and for no others.
    Rules(Vec<String>),
}

/// In how many things the code does not fit after an edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misfits {
    Exactly(usize),
    /// One at least. A type with another name is another one wherever it is referred to.
    Several,
}

/// Makes an edit of one kind somewhere in the code. `None` if there is nothing to make it of.
type Edit = fn(&mut Code, &File, &mut Random) -> Option<Misfits>;

/// The kinds of edit after which the code fits as it did before.
pub const FITTING: [(&str, Edit); 17] = [
    ("a field is null less often", Code::null_less_often),
    ("an input takes null more often", Code::takes_null_more_often),
    ("a default is not said", Code::default_not_said),
    ("a default is written otherwise", Code::default_written_otherwise),
    ("readers are told something else", Code::other_words),
    ("everything is in another order", Code::another_order),
    ("an interface has other fields", Code::interface_with_other_fields),
    ("directives are others, or not there", Code::other_directives),
    ("an input object takes any number of its fields", Code::any_number_of_fields),
    ("where operations start is not said", Code::roots_not_said),
    ("a field is missing, and is named", Code::field_missing),
    ("an object type is missing, and is named", Code::type_missing),
    ("a type is not there, and nothing leads to it", Code::type_out_of_reach),
    ("a directive has a rule", Code::rule),
    ("a directive has rules for the types that it is applied to", Code::rules_for_types),
    ("the rule of a directive is missing, and is named", Code::rule_missing),
    ("a directive with a rule is applied in other words", Code::applied_in_other_words),
];

/// The kinds of edit after which the code does not fit, whatever it was before.
pub const MISFITTING: [(&str, Edit); 40] = [
    ("a field is null more often", Code::null_more_often),
    ("an input takes null less often", Code::takes_null_less_often),
    ("a field is of another type", Code::field_of_another_type),
    ("an input is of another type", Code::input_of_another_type),
    ("a field is not there", |code, file, random| code.edit_field(file, Change::Gone, random)),
    ("a field is one too many", |code, file, random| code.edit_field(file, Change::New, random)),
    ("a field has another name", |code, file, random| code.edit_field(file, Change::Renamed, random)),
    ("a field is there twice", |code, file, random| code.edit_field(file, Change::Twice, random)),
    ("an argument is not there", |code, file, random| code.edit_given(file, true, Change::Gone, random)),
    ("an argument is one too many", |code, file, random| code.edit_given(file, true, Change::New, random)),
    ("an argument has another name", |code, file, random| code.edit_given(file, true, Change::Renamed, random)),
    ("an argument is there twice", |code, file, random| code.edit_given(file, true, Change::Twice, random)),
    ("an input field is not there", |code, file, random| code.edit_given(file, false, Change::Gone, random)),
    ("an input field is one too many", |code, file, random| code.edit_given(file, false, Change::New, random)),
    ("an input field has another name", |code, file, random| code.edit_given(file, false, Change::Renamed, random)),
    ("an input field is there twice", |code, file, random| code.edit_given(file, false, Change::Twice, random)),
    ("a value is not there", |code, file, random| code.edit_value(file, Change::Gone, random)),
    ("a value is one too many", |code, file, random| code.edit_value(file, Change::New, random)),
    ("a value has another name", |code, file, random| code.edit_value(file, Change::Renamed, random)),
    ("a value is there twice", |code, file, random| code.edit_value(file, Change::Twice, random)),
    ("a default is another", |code, file, random| code.other_default(file, true, random)),
    ("a default is one too many", |code, file, random| code.other_default(file, false, random)),
    ("a type is not there, and something leads to it", Code::type_not_there),
    ("a type is one too many", Code::type_too_many),
    ("a type has another name", Code::type_renamed),
    ("a type is of another kind", Code::type_of_another_kind),
    ("an object type is in a list no more", |code, file, random| code.edit_list(file, true, random)),
    ("an object type is in a list too many", |code, file, random| code.edit_list(file, false, random)),
    ("an input object takes one of its fields", Code::one_of_its_fields),
    ("operations start elsewhere", |code, file, random| code.other_root(file, true, random)),
    ("operations start that the schema has not", |code, file, random| code.other_root(file, false, random)),
    ("something that is not missing is named", Code::named_and_not_missing),
    ("nothing is said of a directive", Code::nothing_said_of_a_directive),
    ("a directive has rules, and none for a type that it is applied to", Code::no_rule_for_a_type),
    ("a directive has a rule, and is applied where none can stand", Code::rule_where_none_can_stand),
    ("a directive that only clients apply is missing", Code::rule_for_what_clients_apply),
    ("two things are said of a directive", Code::two_things_said_of_a_directive),
    ("something is said of a directive that the schema has not", Code::said_of_no_directive),
    ("the rule of a directive takes other arguments", Code::rule_with_other_arguments),
    ("a directive with a rule is applied in the code alone", Code::applied_in_the_code_alone),
];

/// Whether the directive named `name` is for operations and for nothing of a schema.
fn for_clients_alone(file: &File, name: &str) -> bool {
    file.outline.directives.iter().any(|directive| directive.name == name && directive.locations.iter().all(|location| is_in_operations(*location)))
}

/// What becomes of a thing that has a name.
#[derive(Clone, Copy)]
enum Change {
    Gone,
    New,
    Renamed,
    Twice,
}

impl Change {
    /// Does this to one of `all` whose name is `known`.
    fn make<T: Clone>(self, all: &mut Vec<T>, name: fn(&mut T) -> &mut String, known: impl Fn(&str) -> bool, random: &mut Random) -> Option<Misfits> {
        let at: Vec<usize> = (0..all.len()).filter(|at| known(name(&mut all[*at]))).collect();
        let at = *one_of(&at, random)?;
        let to = random.below(all.len() + 1);
        Some(Misfits::Exactly(match self {
            Change::Gone => {
                all.remove(at);
                1
            }
            Change::Renamed => {
                name(&mut all[at]).push('_');
                2
            }
            Change::Twice => {
                all.insert(to, all[at].clone());
                1
            }
            Change::New => {
                let mut new = all[at].clone();
                *name(&mut new) = format!("new{}", random.below(100));
                all.insert(to, new);
                1
            }
        }))
    }
}

/// Where an argument is, or an input field: the numbers of its type, its field and itself.
#[derive(Clone, Copy)]
struct At(usize, Option<usize>, usize);

const FITS: Option<Misfits> = Some(Misfits::Exactly(0));
const ONE: Option<Misfits> = Some(Misfits::Exactly(1));

/// One of `all`, if there is any.
fn one_of<'t, T>(all: &'t [T], random: &mut Random) -> Option<&'t T> {
    (!all.is_empty()).then(|| &all[random.below(all.len())])
}

fn find<'a>(types: &'a [Type], name: &str) -> Option<&'a Type> {
    types.iter().find(|ty| ty.name == name)
}

/// The name of the directive that `mark` applies.
fn applied_by(mark: &str) -> &str {
    mark[1..].split('(').next().expect("there is a first part")
}

/// The constant that `text` is.
fn read(text: &str) -> Value {
    let document: Document = format!("directive @d(a: Int = {text}) on FIELD").parse().expect("a constant");
    match document.definitions().iter().next() {
        Some(Definition::Directive(directive)) => Value::of(directive.arguments().iter().next().unwrap().default_value().unwrap()).unwrap(),
        _ => unreachable!("it is a directive"),
    }
}

/// What `value` comes to for type `ty`, in one way of the many that it can be written in: a list
/// where one is expected, a number as a number, and an input object with the defaults of what it
/// leaves out, in the order of their names.
fn plain(schema: &Schema, ty: TypeRef, value: &Value) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    if let Some(item) = ty.item() {
        return Value::List(value.as_list().unwrap_or(std::slice::from_ref(value)).iter().map(|one| plain(schema, item, one)).collect());
    }
    let named = schema.type_definition(ty.named());
    match (value, ty.named()) {
        (Value::Object(_), _) if named.kind() == TypeKind::InputObject => {
            let of = |name: &str| value.get(name).or_else(|| named.input_field(name)?.default_value());
            let mut fields: Vec<_> = named.input_fields().iter().filter_map(|field| Some((field.name().into(), plain(schema, field.ty(), of(field.name())?)))).collect();
            fields.sort_by(|(a, _): &(Box<str>, Value), (b, _)| a.cmp(b));
            Value::Object(fields)
        }
        (_, TypeId::FLOAT) => Value::from(value.as_f64().expect("a number")),
        (Value::Int(text), TypeId::ID) => Value::String(text.clone()),
        _ => value.clone(),
    }
}

/// `value`, which is one of type `ty`, as a text that comes to the same.
fn otherwise(schema: &Schema, ty: TypeRef, value: &Value, random: &mut Random) -> String {
    if value.is_null() {
        return "null".to_owned();
    }
    if let Some(item) = ty.item() {
        return match value.as_list() {
            Some([one]) if one.as_list().is_none() && !one.is_null() && random.maybe() => otherwise(schema, item, one, random),
            Some(items) => format!("[{}]", items.iter().map(|one| otherwise(schema, item, one, random)).collect::<Vec<_>>().join(", ")),
            None if random.maybe() => format!("[{}]", otherwise(schema, item, value, random)),
            None => otherwise(schema, item, value, random),
        };
    }
    let named = schema.type_definition(ty.named());
    match (value, ty.named()) {
        (Value::Object(given), _) if named.kind() == TypeKind::InputObject => {
            let mut fields: Vec<(&str, &Value)> = given.iter().map(|(name, value)| (&**name, value)).collect();
            // What is left out and has a default can be said as well.
            fields.extend(named.input_fields().iter().filter(|field| value.get(field.name()).is_none()).filter_map(|field| Some((field.name(), field.default_value()?))));
            fields.retain(|(name, _)| value.get(name).is_some() || random.maybe());
            random.shuffle(&mut fields);
            let fields = fields.into_iter().map(|(name, value)| format!("{name}: {}", otherwise(schema, named.input_field(name).unwrap().ty(), value, random)));
            format!("{{{}}}", fields.collect::<Vec<_>>().join(" "))
        }
        (Value::Int(text), TypeId::FLOAT) => random.pick(&[format!("{text}.0"), format!("{text}e0")].each_ref().map(|text| &**text)).to_owned(),
        (Value::Float(_), TypeId::FLOAT) if value.as_f64() == Some(1.0) => "1".to_owned(),
        (Value::Int(text), TypeId::ID) => format!("\"{text}\""),
        _ => value.to_string(),
    }
}

impl Code {
    /// The code that says what the schema says, and that its directives do nothing.
    pub fn of(file: &File) -> Code {
        let names = file.outline.directives.iter().chain(&file.outline.rules).map(|directive| directive.name.clone());
        let behind = names.chain(["mark", "note"].map(str::to_owned)).map(|name| (name, Behind::Ignored)).collect();
        Code { outline: file.outline.clone(), missing: Vec::new(), behind }
    }

    fn types(&mut self) -> &mut Vec<Type> {
        &mut self.outline.types
    }

    /// The types of one of these kinds that are in the schema too, by their places.
    fn of_kind(&self, file: &File, kinds: &[TypeKind]) -> Vec<usize> {
        let known = |at: &usize| find(&file.outline.types, &self.outline.types[*at].name).is_some();
        self.outline.of_kind(kinds).into_iter().filter(known).collect()
    }

    /// Every field of an object type that is in the schema too: where it is, and the type that it
    /// has there.
    fn fields(&self, file: &File) -> Vec<(usize, usize, String)> {
        let mut all = Vec::new();
        for at in self.of_kind(file, &[TypeKind::Object]) {
            let ty = &self.outline.types[at];
            let theirs = find(&file.outline.types, &ty.name).unwrap();
            for (number, field) in ty.fields.iter().enumerate() {
                all.extend(theirs.fields.iter().find(|theirs| theirs.name == field.name).map(|theirs| (at, number, theirs.ty.clone())));
            }
        }
        all
    }

    /// Every argument of such a field and every input field that is in the schema too, with what
    /// it is there.
    fn inputs(&self, file: &File) -> Vec<(At, Given)> {
        let mut all = Vec::new();
        let mut add = |own: &[Given], theirs: &[Given], at: &dyn Fn(usize) -> At| {
            for (number, own) in own.iter().enumerate() {
                all.extend(theirs.iter().find(|theirs| theirs.name == own.name).map(|theirs| (at(number), theirs.clone())));
            }
        };
        for at in self.of_kind(file, &[TypeKind::Object, TypeKind::InputObject]) {
            let ty = &self.outline.types[at];
            let theirs = find(&file.outline.types, &ty.name).unwrap();
            add(&ty.given, &theirs.given, &|given| At(at, None, given));
            for (number, field) in ty.fields.iter().enumerate() {
                if let Some(theirs) = theirs.fields.iter().find(|theirs| theirs.name == field.name) {
                    add(&field.arguments, &theirs.arguments, &|given| At(at, Some(number), given));
                }
            }
        }
        all
    }

    fn input(&mut self, At(ty, field, given): At) -> &mut Given {
        let ty = &mut self.outline.types[ty];
        match field {
            Some(field) => &mut ty.fields[field].arguments[given],
            None => &mut ty.given[given],
        }
    }

    fn is_missing(&self, name: &str) -> bool {
        self.missing.iter().any(|missing| missing == name)
    }

    /// Whether anything of the code but itself asks for the type named `name`: a field, an argument
    /// or an input field of it, a union or an interface that the schema has it in, or an operation
    /// that starts there. What an interface has is not looked at.
    fn leads_to(&self, file: &File, name: &str) -> bool {
        let refers = |ty: &Type| {
            let fields = ty.fields.iter().filter(|_| ty.kind == TypeKind::Object);
            let inputs = fields.clone().flat_map(|field| &field.arguments).chain(&ty.given);
            fields.map(|field| &field.ty).chain(inputs.map(|input| &input.ty)).any(|ty| named(ty) == name)
        };
        self.outline.types.iter().filter(|ty| ty.name != name).any(refers) || self.lists(file, name) > 0
    }

    /// How many unions and interfaces of the code the object type named `name` should be in, and
    /// how many operations should start there.
    fn lists(&self, file: &File, name: &str) -> usize {
        let has = |listed: &str| find(&self.outline.types, listed).is_some();
        let unions = file.outline.types.iter().filter(|ty| ty.kind == TypeKind::Union && has(&ty.name) && ty.of.iter().any(|member| member == name));
        let interfaces = find(&file.outline.types, name).filter(|ty| ty.kind == TypeKind::Object).map_or(0, |ty| ty.of.iter().filter(|listed| has(listed)).count());
        unions.count() + interfaces + file.outline.roots.iter().flatten().filter(|root| *root == name).count()
    }

    /// Takes the type at `at` out, and out of every list that it is in.
    fn take_out(&mut self, at: usize) -> Type {
        let taken = self.types().remove(at);
        self.types().iter_mut().for_each(|ty| ty.of.retain(|listed| *listed != taken.name));
        self.outline.roots.iter_mut().filter(|root| root.as_ref() == Some(&taken.name)).for_each(|root| *root = None);
        taken
    }

    /// The schema that a server with this code would have by itself, if it took what the code need
    /// not say from the file: what is said to be missing and what nothing leads to, defaults,
    /// directives, the fields of interfaces, and where operations start.
    pub fn served(&self, file: &File) -> Outline {
        let (mut code, theirs) = (self.clone(), &file.outline);
        for (at, theirs) in self.inputs(file) {
            let input = code.input(at);
            input.default = input.default.take().or(theirs.default);
        }
        let mut served = code.outline;
        (served.directives, served.rules) = (theirs.directives.clone(), theirs.rules.clone());
        for (root, theirs) in served.roots.iter_mut().zip(&theirs.roots) {
            *root = root.take().or_else(|| theirs.clone());
        }
        for ty in &mut served.types {
            let Some(theirs) = find(&theirs.types, &ty.name) else { continue };
            for field in theirs.fields.iter().filter(|field| self.is_missing(&format!("{}.{}", ty.name, field.name))) {
                if ty.kind == TypeKind::Object && ty.fields.iter().all(|own| own.name != field.name) {
                    ty.fields.push(field.clone());
                }
            }
            if ty.kind == TypeKind::Interface && theirs.kind == ty.kind {
                // The arguments of its object types are of its own types, null or not.
                let own = std::mem::replace(&mut ty.fields, theirs.fields.clone());
                for field in &mut ty.fields {
                    let Some(own) = own.iter().find(|own| own.name == field.name) else { continue };
                    for argument in &mut field.arguments {
                        let own = own.arguments.iter().find(|own| own.name == argument.name);
                        let alike = |own: &&Given| named(&own.ty) == named(&argument.ty) && levels(&own.ty).len() == levels(&argument.ty).len();
                        if let Some(own) = own.filter(alike) {
                            argument.ty = own.ty.clone();
                        }
                    }
                }
            }
        }
        for gone in theirs.types.iter().filter(|ty| find(&self.outline.types, &ty.name).is_none()) {
            if self.is_missing(&gone.name) || !self.leads_to(file, &gone.name) {
                for ty in &mut served.types {
                    if find(&theirs.types, &ty.name).is_some_and(|theirs| theirs.of.contains(&gone.name)) {
                        ty.of.push(gone.name.clone());
                    }
                }
                served.types.push(gone.clone());
            }
        }
        served
    }

    // ---- Edits after which the code fits -----------------------------------------------------

    /// Turns a level of a type, null or not: one of which `is` holds, for what it is in the code
    /// and in the schema.
    fn turn(own: &mut String, theirs: &str, is: fn(bool, bool) -> bool, random: &mut Random) -> Option<()> {
        let mut turned = levels(own);
        let spots: Vec<usize> = turned.iter().zip(levels(theirs)).enumerate().filter(|(_, (own, theirs))| is(**own, *theirs)).map(|(level, _)| level).collect();
        turned[*one_of(&spots, random)?] ^= true;
        *own = wrapped(named(own), &turned);
        Some(())
    }

    fn turn_field(&mut self, file: &File, is: fn(bool, bool) -> bool, random: &mut Random) -> Option<()> {
        let fields = self.fields(file);
        (0..50).find_map(|_| {
            let (at, field, theirs) = one_of(&fields, random)?;
            Code::turn(&mut self.types()[*at].fields[*field].ty, theirs, is, random)
        })
    }

    /// Returns where the input is.
    fn turn_input(&mut self, file: &File, is: fn(bool, bool) -> bool, random: &mut Random) -> Option<At> {
        let inputs = self.inputs(file);
        (0..50).find_map(|_| {
            let (at, theirs) = one_of(&inputs, random)?;
            Code::turn(&mut self.input(*at).ty, &theirs.ty, is, random).map(|()| *at)
        })
    }

    fn null_less_often(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        self.turn_field(file, |own, _| !own, random).and(FITS)
    }

    /// The argument of a field that an interface declares is of that type in all of its types.
    fn takes_null_more_often(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let at = self.turn_input(file, |own, _| own, random)?;
        let (ty, argument) = (self.input(at).ty.clone(), self.input(at).name.clone());
        if let At(of, Some(field), _) = at {
            let field = self.types()[of].fields[field].name.clone();
            if self.types().iter().any(|ty| ty.kind == TypeKind::Interface && ty.fields.iter().any(|declared| declared.name == field)) {
                let all = self.types().iter_mut().flat_map(|ty| &mut ty.fields).filter(|other| other.name == field).flat_map(|other| &mut other.arguments);
                all.filter(|other| other.name == argument).for_each(|other| other.ty = ty.clone());
            }
        }
        FITS
    }

    /// One of the inputs that have a default in the code, with the one of the schema.
    fn defaulted(&mut self, file: &File, random: &mut Random) -> Option<(At, Given)> {
        let mut inputs = self.inputs(file);
        inputs.retain(|(at, _)| self.input(*at).default.is_some());
        one_of(&inputs, random).cloned()
    }

    fn default_not_said(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let (at, _) = self.defaulted(file, random)?;
        self.input(at).default = None;
        FITS
    }

    fn default_written_otherwise(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        (0..20).find_map(|_| {
            let (at, theirs) = self.defaulted(file, random)?;
            let ty = type_ref(&file.schema, &theirs.ty).expect("the schema has the type");
            let own = self.input(at).default.as_mut().expect("it has a default");
            let other = otherwise(&file.schema, ty, &read(own), random);
            let is_new = read(&other) != read(own);
            *own = other;
            is_new.then_some(())
        })?;
        FITS
    }

    fn other_words(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        self.outline.change_what_is_said(random);
        let urls = [None, Some("https://a"), Some("https://b")];
        let url = random.pick(&urls);
        self.types().iter_mut().filter(|ty| ty.kind == TypeKind::Scalar).for_each(|ty| ty.url = url);
        // What has a rule is more than words.
        for name in ["own", "role"] {
            if self.behind.iter().any(|(known, behind)| known == name && *behind != Behind::Ignored) || self.is_missing(&format!("@{name}")) {
                self.applied_as_in(file, name);
            }
        }
        FITS
    }

    /// Leaves the directive named `name` in the code only where the schema applies it too.
    fn applied_as_in(&mut self, file: &File, name: &str) {
        for (ty, field, theirs) in self.guarded(file) {
            self.said(ty, field).marks.retain(|mark| applied_by(mark) != name || theirs.contains(mark));
        }
    }

    /// Every place of the code that a rule can stand before and that is in the schema too: its type and
    /// its field, by their numbers, and the directives that the schema applies to it.
    fn guarded(&self, file: &File) -> Vec<(usize, Option<usize>, Vec<&'static str>)> {
        let mut all = Vec::new();
        for at in self.outline.of_kind(&[TypeKind::Object, TypeKind::Interface]) {
            let ty = &self.outline.types[at];
            let Some(theirs) = find(&file.outline.types, &ty.name) else { continue };
            all.push((at, None, theirs.said.marks.clone()));
            for (number, field) in ty.fields.iter().enumerate() {
                all.extend(theirs.fields.iter().find(|theirs| theirs.name == field.name).map(|theirs| (at, Some(number), theirs.said.marks.clone())));
            }
        }
        all
    }

    fn said(&mut self, ty: usize, field: Option<usize>) -> &mut Said {
        let ty = &mut self.outline.types[ty];
        match field {
            Some(field) => &mut ty.fields[field].said,
            None => &mut ty.said,
        }
    }

    fn another_order(&mut self, _: &File, random: &mut Random) -> Option<Misfits> {
        self.outline.shuffle(random);
        FITS
    }

    /// A field can be of any type, also of one that the code does not have.
    fn interface_with_other_fields(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let at = *one_of(&self.of_kind(file, &[TypeKind::Interface]), random)?;
        let got = Outline::names(&file.outline.types, Used::Got);
        let fields = &mut self.types()[at].fields;
        let some = random.below(fields.len().max(1));
        match random.below(4) {
            0 if !fields.is_empty() => drop(fields.remove(some)),
            1 if !fields.is_empty() => fields[some].ty = random_type(&got, random),
            2 => fields.clear(),
            _ => fields.push(field("other", &random_type(&got, random))),
        }
        FITS
    }

    /// Those that have a rule are defined as the schema has them.
    fn other_directives(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        match random.maybe() {
            true => self.outline.directives.clear(),
            false => self.outline.change_directive(&file.schema, random),
        }
        let behind = &self.behind;
        self.outline.rules.retain(|rule| behind.iter().any(|(name, behind)| *name == rule.name && *behind != Behind::Ignored));
        FITS
    }

    fn any_number_of_fields(&mut self, _: &File, _: &mut Random) -> Option<Misfits> {
        let input = self.types().iter_mut().find(|ty| ty.one_of)?;
        input.one_of = false;
        FITS
    }

    fn roots_not_said(&mut self, _: &File, random: &mut Random) -> Option<Misfits> {
        let all = random.maybe();
        self.outline.roots.iter_mut().for_each(|root| *root = root.take().filter(|_| !all && random.maybe()));
        FITS
    }

    fn field_missing(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let (at, field, _) = one_of(&self.fields(file), random)?.clone();
        let ty = &mut self.types()[at];
        let name = format!("{}.{}", ty.name, ty.fields.remove(field).name);
        self.missing.push(name);
        FITS
    }

    /// The fields that lead to it are missing as well. It is named if it has to be, and otherwise
    /// half of the time.
    fn type_missing(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let query = file.outline.roots[0].as_ref();
        let objects: Vec<usize> = self.of_kind(file, &[TypeKind::Object]).into_iter().filter(|at| Some(&self.outline.types[*at].name) != query).collect();
        let at = *one_of(&objects, random)?;
        let needed = self.lists(file, &self.outline.types[at].name) > 0;
        let name = self.take_out(at).name;
        let mut missing = Vec::new();
        for ty in self.types().iter_mut().filter(|ty| ty.kind == TypeKind::Object) {
            missing.extend(ty.fields.iter().filter(|field| named(&field.ty) == name).map(|field| format!("{}.{}", ty.name, field.name)));
            ty.fields.retain(|field| named(&field.ty) != name);
        }
        if needed || random.maybe() {
            missing.push(name);
        }
        random.shuffle(&mut missing);
        self.missing.extend(missing);
        FITS
    }

    fn type_out_of_reach(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let all = (0..self.outline.types.len()).filter(|at| !self.leads_to(file, &self.outline.types[*at].name)).collect::<Vec<_>>();
        let at = *one_of(&all, random)?;
        self.take_out(at);
        FITS
    }

    /// Says that this is behind the directive named `name`, and nothing else, and defines and applies it as
    /// the schema does.
    fn stands(&mut self, file: &File, name: &str, behind: Option<Behind>) {
        self.behind.retain(|(known, _)| known != name);
        self.missing.retain(|missing| missing.strip_prefix('@') != Some(name));
        self.behind.extend(behind.map(|behind| (name.to_owned(), behind)));
        self.outline.rules.retain(|rule| rule.name != name);
        self.outline.rules.extend(file.outline.rules.iter().find(|rule| rule.name == name).cloned());
        self.applied_as_in(file, name);
    }

    fn rule(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        self.stands(file, random.pick(&["own", "role"]), Some(Behind::Rule));
        FITS
    }

    /// Some of the types need not have one.
    fn rules_for_types(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let name = random.pick(&["own", "role"]);
        let mut types: Vec<String> = file.outline.applied(name).into_iter().flatten().flatten().collect();
        types.push(one_of(&file.outline.objects(), random)?.clone());
        random.shuffle(&mut types);
        self.stands(file, name, Some(Behind::Rules(types)));
        FITS
    }

    fn rule_missing(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        // One that is applied to nothing can be missing too, if it is not for clients alone.
        let name = random.pick(&["own", "own", "role", "role", "label"]);
        if for_clients_alone(file, name) {
            return None;
        }
        self.stands(file, name, None);
        self.missing.push(format!("@{name}"));
        FITS
    }

    fn applied_in_other_words(&mut self, file: &File, _: &mut Random) -> Option<Misfits> {
        self.stands(file, "role", Some(Behind::Rule));
        let mut any = false;
        for (ty, field, _) in self.guarded(file) {
            for mark in self.said(ty, field).marks.iter_mut().filter(|mark| **mark == "@role(of: \"a\", any: 1)") {
                (*mark, any) = ("@role(any: [1] of: \"a\")", true);
            }
        }
        any.then_some(Misfits::Exactly(0))
    }

    // ---- Edits after which it does not --------------------------------------------------------

    fn null_more_often(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        self.turn_field(file, |own, theirs| own && theirs, random).and(ONE)
    }

    fn takes_null_less_often(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        self.turn_input(file, |own, theirs| !own && !theirs, random).and(ONE)
    }

    /// A type like `ty` that is one of another of `names`, or has a list more or less.
    fn other_type(ty: &str, names: &[String], random: &mut Random) -> String {
        let mut levels = levels(ty);
        let others: Vec<&str> = names.iter().map(String::as_str).filter(|name| *name != named(ty)).collect();
        match random.below(4) {
            0 => levels.insert(random.below(levels.len() + 1), random.maybe()),
            1 if levels.len() > 1 => drop(levels.remove(random.below(levels.len()))),
            _ => return wrapped(random.pick(&others), &levels),
        }
        wrapped(named(ty), &levels)
    }

    fn field_of_another_type(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let (at, field, _) = one_of(&self.fields(file), random)?.clone();
        let ty = &mut self.types()[at].fields[field].ty;
        *ty = Code::other_type(ty, &Outline::names(&file.outline.types, Used::Got), random);
        ONE
    }

    fn input_of_another_type(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let (at, _) = one_of(&self.inputs(file), random)?.clone();
        let ty = &mut self.input(at).ty;
        *ty = Code::other_type(ty, &Outline::names(&file.outline.types, Used::Given), random);
        ONE
    }

    fn edit_field(&mut self, file: &File, change: Change, random: &mut Random) -> Option<Misfits> {
        let at = *one_of(&self.of_kind(file, &[TypeKind::Object]), random)?;
        let ty = &mut self.types()[at];
        let theirs = find(&file.outline.types, &ty.name).unwrap();
        change.make(&mut ty.fields, |field| &mut field.name, |name| theirs.fields.iter().any(|field| field.name == name), random)
    }

    /// Of an argument, or of an input field.
    fn edit_given(&mut self, file: &File, argument: bool, change: Change, random: &mut Random) -> Option<Misfits> {
        let mut inputs = self.inputs(file);
        inputs.retain(|(At(_, field, _), _)| field.is_some() == argument);
        let (At(at, field, _), _) = one_of(&inputs, random)?.clone();
        let ty = &mut self.types()[at];
        let theirs = find(&file.outline.types, &ty.name).unwrap();
        let (own, theirs) = match field {
            Some(field) => {
                let field = &mut ty.fields[field];
                (&mut field.arguments, &theirs.fields.iter().find(|theirs| theirs.name == field.name).unwrap().arguments)
            }
            None => (&mut ty.given, &theirs.given),
        };
        change.make(own, |given| &mut given.name, |name| theirs.iter().any(|given| given.name == name), random)
    }

    fn edit_value(&mut self, file: &File, change: Change, random: &mut Random) -> Option<Misfits> {
        let at = *one_of(&self.of_kind(file, &[TypeKind::Enum]), random)?;
        change.make(&mut self.types()[at].values, |(name, _)| name, |_| true, random)
    }

    /// A default that comes to something else than the one of the schema, or that is one where the
    /// schema has none.
    fn other_default(&mut self, file: &File, has_one: bool, random: &mut Random) -> Option<Misfits> {
        let mut inputs = self.inputs(file);
        inputs.retain(|(_, theirs)| theirs.default.is_some() == has_one);
        (0..50).find_map(|_| {
            let (at, theirs) = one_of(&inputs, random)?;
            let ty = type_ref(&file.schema, &theirs.ty).expect("the schema has the type");
            let other = constant(&file.schema, ty, 1, random);
            let comes_to = |text: &str| plain(&file.schema, ty, &read(text));
            if theirs.default.as_ref().is_some_and(|theirs| comes_to(theirs) == comes_to(&other)) {
                return None;
            }
            self.input(*at).default = Some(other);
            Some(())
        })?;
        ONE
    }

    /// It goes with everything that is of it.
    fn type_not_there(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let all = (0..self.outline.types.len()).filter(|at| self.leads_to(file, &self.outline.types[*at].name)).collect::<Vec<_>>();
        let name = self.types().remove(*one_of(&all, random)?).name;
        let other = |ty: &str| named(ty) != name;
        for ty in self.types() {
            ty.of.retain(|listed| *listed != name);
            ty.fields.retain(|field| other(&field.ty));
            ty.fields.iter_mut().for_each(|field| field.arguments.retain(|argument| other(&argument.ty)));
            ty.given.retain(|field| other(&field.ty));
        }
        self.outline.roots.iter_mut().filter(|root| root.as_ref() == Some(&name)).for_each(|root| *root = None);
        Some(Misfits::Several)
    }

    /// An object type may be of an interface and in a union: that is the same mistake.
    fn type_too_many(&mut self, _: &File, random: &mut Random) -> Option<Misfits> {
        self.outline.add_type(random);
        ONE
    }

    fn type_renamed(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let at = *one_of(&self.of_kind(file, &[TypeKind::Scalar, TypeKind::Object, TypeKind::Interface, TypeKind::Union, TypeKind::Enum, TypeKind::InputObject]), random)?;
        let was = self.types()[at].name.clone();
        let is = format!("{was}_");
        let rename = |ty: &mut String| *ty = if named(ty) == was { wrapped(&is, &levels(ty)) } else { ty.clone() };
        for ty in self.types() {
            ty.of.iter_mut().for_each(rename);
            ty.fields.iter_mut().for_each(|field| rename(&mut field.ty));
            ty.fields.iter_mut().flat_map(|field| &mut field.arguments).chain(&mut ty.given).for_each(|given| rename(&mut given.ty));
            rename(&mut ty.name);
        }
        self.outline.roots.iter_mut().flatten().for_each(rename);
        Some(Misfits::Several)
    }

    fn type_of_another_kind(&mut self, _: &File, random: &mut Random) -> Option<Misfits> {
        self.outline.change_kind(random);
        Some(Misfits::Several)
    }

    /// Takes an object type out of a union or an interface that it is in, or puts it into one that
    /// it is not in.
    fn edit_list(&mut self, file: &File, is_in: bool, random: &mut Random) -> Option<Misfits> {
        let mut spots = Vec::new();
        for list in self.of_kind(file, &[TypeKind::Union, TypeKind::Interface]) {
            for object in self.of_kind(file, &[TypeKind::Object]) {
                let (of, ty) = (&self.outline.types[list], &self.outline.types[object]);
                let (at, name) = if of.kind == TypeKind::Union { (list, &ty.name) } else { (object, &of.name) };
                if find(&file.outline.types, &self.outline.types[at].name).unwrap().of.contains(name) == is_in {
                    spots.push((at, if at == list { object } else { list }));
                }
            }
        }
        let (at, listed) = *one_of(&spots, random)?;
        let name = self.types()[listed].name.clone();
        match is_in {
            true => self.types()[at].of.retain(|listed| *listed != name),
            false => self.types()[at].of.push(name),
        }
        ONE
    }

    fn one_of_its_fields(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let any = self.of_kind(file, &[TypeKind::InputObject]).into_iter().filter(|at| !find(&file.outline.types, &self.outline.types[*at].name).unwrap().one_of);
        let at = *one_of(&any.collect::<Vec<_>>(), random)?;
        self.types()[at].one_of = true;
        ONE
    }

    /// At another type than in the schema, or at one where the schema has none.
    fn other_root(&mut self, file: &File, has_one: bool, random: &mut Random) -> Option<Misfits> {
        let at = *one_of(&(0..3).filter(|at| file.outline.roots[*at].is_some() == has_one).collect::<Vec<_>>(), random)?;
        let mut others = self.of_kind(file, &[TypeKind::Object]);
        others.retain(|other| Some(&self.outline.types[*other].name) != file.outline.roots[at].as_ref());
        self.outline.roots[at] = Some(self.outline.types[*one_of(&others, random)?].name.clone());
        ONE
    }

    fn named_and_not_missing(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let there = one_of(&self.fields(file), random).cloned();
        let object = *one_of(&self.of_kind(file, &[TypeKind::Object]), random)?;
        let other = *one_of(&self.of_kind(file, &[TypeKind::Scalar, TypeKind::Interface, TypeKind::Union, TypeKind::Enum, TypeKind::InputObject]), random)?;
        let name = |at: usize| &self.outline.types[at].name;
        let missing = match random.below(6) {
            0 => name(object).clone(),
            1 => name(other).clone(),
            2 => format!("{}.nothing", name(object)),
            3 => format!("{}.nothing", name(other)),
            4 => "Nothing".to_owned(),
            _ => {
                let (at, field, _) = there?;
                format!("{}.{}", name(at), self.outline.types[at].fields[field].name)
            }
        };
        self.missing.push(missing);
        ONE
    }

    /// It is told once, wherever it is applied and however often.
    fn nothing_said_of_a_directive(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let clients = file.outline.directives.iter().filter(|directive| directive.locations.iter().any(|location| is_in_operations(*location)));
        let clients = clients.map(|directive| directive.name.as_str());
        let applied = ["mark", "note", "own", "role"].into_iter().filter(|name| !file.outline.applied(name).is_empty());
        let name = one_of(&clients.chain(applied).collect::<Vec<_>>(), random)?.to_string();
        self.stands(file, &name, None);
        ONE
    }

    /// It is told wherever it is applied to the type, or to an interface that it implements.
    fn no_rule_for_a_type(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let name = random.pick(&["own", "role"]);
        let applied = file.outline.applied(name);
        let needed: Vec<String> = applied.iter().flatten().flatten().filter(|ty| !self.is_missing(ty)).cloned().collect();
        let without = one_of(&needed, random)?;
        let others: Vec<String> = file.outline.objects().into_iter().filter(|other| other != without).collect();
        self.stands(file, name, Some(Behind::Rules(others)));
        Some(Misfits::Exactly(applied.iter().flatten().filter(|types| types.contains(without)).count()))
    }

    /// Whether the rule is there or is missing. It is told wherever that is.
    fn rule_where_none_can_stand(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let name = random.pick(&["mark", "note"]);
        let count = file.outline.applied(name).iter().filter(|types| types.is_none()).count();
        match random.maybe() {
            true => self.stands(file, name, Some(Behind::Rule)),
            false => {
                self.stands(file, name, None);
                self.missing.push(format!("@{name}"));
            }
        }
        (count > 0).then_some(Misfits::Exactly(count))
    }

    /// Nobody is asked about what a client writes, so nothing can be closed by it.
    fn rule_for_what_clients_apply(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let name = random.pick(&["tag", "slow"]);
        if !for_clients_alone(file, name) {
            return None;
        }
        self.stands(file, name, None);
        self.missing.push(format!("@{name}"));
        ONE
    }

    fn two_things_said_of_a_directive(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let name = random.pick(&["own", "role"]);
        let (rule, ignored, missing) = random.pick(&[(true, true, false), (true, false, true), (false, true, true)]);
        self.stands(file, name, rule.then_some(Behind::Rule));
        self.behind.extend(ignored.then(|| (name.to_owned(), Behind::Ignored)));
        self.missing.extend(missing.then(|| format!("@{name}")));
        ONE
    }

    /// It has none of this name, or it is one that the specification defines.
    fn said_of_no_directive(&mut self, _: &File, random: &mut Random) -> Option<Misfits> {
        match (random.pick(&["nothing", "deprecated", "skip"]), random.below(3)) {
            (name, 0) => self.missing.push(format!("@{name}")),
            (name, 1) => self.behind.push((name.to_owned(), Behind::Ignored)),
            _ => self.behind.push(("nothing".to_owned(), Behind::Rule)),
        }
        ONE
    }

    /// The schema does not apply it there, or with other arguments.
    fn applied_in_the_code_alone(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        let (name, mark) = random.pick(&[("own", "@own"), ("role", "@role(of: \"a\")"), ("role", "@role(of: \"c\")")]);
        match random.maybe() {
            true => self.stands(file, name, Some(Behind::Rule)),
            false => {
                self.stands(file, name, None);
                self.missing.push(format!("@{name}"));
            }
        }
        let mut places = self.guarded(file);
        places.retain(|(.., theirs)| !theirs.contains(&mark));
        let (ty, field, _) = one_of(&places, random)?;
        self.said(*ty, *field).marks.push(mark);
        ONE
    }

    fn rule_with_other_arguments(&mut self, file: &File, random: &mut Random) -> Option<Misfits> {
        self.stands(file, "role", Some(Behind::Rule));
        let arguments = &mut self.outline.rules.last_mut().expect("it has the directive").arguments;
        if random.once_in(3) {
            arguments[1].ty = random.pick(&["[Int]!", "[Int!]", "Int", "[String]"]).to_owned();
            return ONE;
        }
        let change = random.pick(&[Change::Gone, Change::New, Change::Renamed, Change::Twice]);
        change.make(arguments, |given| &mut given.name, |_| true, random)
    }
}

impl Outline {
    fn objects(&self) -> Vec<String> {
        self.types.iter().filter(|ty| ty.kind == TypeKind::Object).map(|ty| ty.name.clone()).collect()
    }

    /// The places that the directive named `name` is applied to, as often as it is: for each the object
    /// types that a rule would have to be for, and `None` for one that no rule can stand before.
    fn applied(&self, name: &str) -> Vec<Option<Vec<String>>> {
        let mut all = Vec::new();
        let mut add = |said: &Said, types: Option<&Vec<String>>| {
            let count = said.marks.iter().filter(|mark| applied_by(mark) == name).count();
            all.extend(std::iter::repeat_n(types.cloned(), count));
        };
        add(&self.said, None);
        for ty in &self.types {
            let types = match ty.kind {
                TypeKind::Object => Some(vec![ty.name.clone()]),
                TypeKind::Interface => Some(self.types.iter().filter(|object| object.kind == TypeKind::Object && object.of.contains(&ty.name)).map(|object| object.name.clone()).collect()),
                _ => None,
            };
            add(&ty.said, types.as_ref());
            for field in &ty.fields {
                add(&field.said, types.as_ref());
                field.arguments.iter().for_each(|argument| add(&argument.said, None));
            }
            ty.given.iter().for_each(|field| add(&field.said, None));
            ty.values.iter().for_each(|(_, said)| add(said, None));
        }
        for directive in self.directives.iter().chain(&self.rules) {
            add(&directive.said, None);
            directive.arguments.iter().for_each(|argument| add(&argument.said, None));
        }
        all
    }

    /// The text of the outline as several files, which are to be read in this order: each thing in
    /// any of them, and some types in parts.
    pub fn files(&self, random: &mut Random) -> Vec<String> {
        let (mut outline, mut extensions) = (self.clone(), Vec::new());
        for ty in outline.types.iter_mut().filter(|ty| matches!(ty.kind, TypeKind::Object | TypeKind::Interface)) {
            if ty.fields.len() > 1 && random.once_in(3) {
                let rest = ty.fields.split_off(1 + random.below(ty.fields.len() - 1));
                let of = if random.maybe() { std::mem::take(&mut ty.of) } else { Vec::new() };
                extensions.push(format!("extend {}", Type { said: Said::default(), of, fields: rest, ..ty.clone() }));
            }
        }
        let text = outline.to_string();
        let mut parts: Vec<&str> = text.lines().chain(extensions.iter().map(|extension| extension.trim_end())).collect();
        random.shuffle(&mut parts);
        let mut files = vec![String::from("# one of several"); 1 + random.below(4)];
        for part in parts {
            let file = random.below(files.len());
            files[file] += &format!("{}{part}", random.pick(&["\n", "\r\n", "\n\n"]));
        }
        files
    }
}
