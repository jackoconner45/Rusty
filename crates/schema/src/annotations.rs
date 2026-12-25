//! Annotation tracking for `unevaluatedProperties` and `unevaluatedItems`: annotating checks record which
//! properties and items a schema evaluated. Only schemas that use those keywords compile into these closures.

use std::collections::HashSet;
use std::sync::Arc;

use crate::checks::is_object;
use crate::types::Check;
use crate::value::{Object, Value};

/// What a schema evaluated: property names (or all of them), the evaluated item prefix, items matched by `contains`.
#[derive(Clone, Debug, Default)]
pub struct Annotations {
	pub props: Option<HashSet<String>>,
	pub all_props: bool,
	pub items: usize,
	pub all_items: bool,
	pub indexes: Option<HashSet<usize>>,
}

/// A check that records what it evaluated into `a` when it passes.
pub type AnnotatingCheck = Arc<dyn Fn(&Value, &mut Annotations) -> bool + Send + Sync>;

/// Empty annotations.
pub fn new_annotations() -> Annotations {
	Annotations::default()
}

pub fn merge(a: &mut Annotations, b: &Annotations) {
	if let Some(props) = &b.props {
		for key in props {
			add_prop(a, key.clone());
		}
	}
	a.all_props |= b.all_props;
	if b.items > a.items {
		a.items = b.items;
	}
	a.all_items |= b.all_items;
	if let Some(indexes) = &b.indexes {
		for index in indexes {
			add_index(a, *index);
		}
	}
}

fn add_prop(a: &mut Annotations, key: String) {
	a.props.get_or_insert_with(HashSet::new).insert(key);
}

fn add_index(a: &mut Annotations, index: usize) {
	a.indexes.get_or_insert_with(HashSet::new).insert(index);
}

pub fn annotating_true() -> AnnotatingCheck {
	Arc::new(|_, _| true)
}

pub fn annotating_false() -> AnnotatingCheck {
	Arc::new(|_, _| false)
}

/// The indirection a recursive reference goes through.
pub fn indirect_annotating(slot: Arc<std::sync::OnceLock<AnnotatingCheck>>) -> AnnotatingCheck {
	Arc::new(move |v, a| (slot.get().expect("annotating slot filled"))(v, a))
}

/// A plain check in annotating position: it evaluates nothing that unevaluated* sees.
pub fn ignore_annotations(check: Check) -> AnnotatingCheck {
	Arc::new(move |v, _| check(v))
}

/// An annotating check run as a plain check, with fresh annotations.
pub fn with_fresh_annotations(check: AnnotatingCheck) -> Check {
	Arc::new(move |v| {
		let mut annotations = new_annotations();
		check(v, &mut annotations)
	})
}

thread_local! {
	static SCOPE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Push `uri` onto the dynamic scope while `f` runs.
pub fn with_scope<R>(uri: &str, f: impl FnOnce() -> R) -> R {
	SCOPE.with(|scope| scope.borrow_mut().push(uri.to_owned()));
	let result = f();
	SCOPE.with(|scope| {
		scope.borrow_mut().pop();
	});
	result
}

/// The current dynamic scope, outermost first.
pub fn scope_snapshot() -> Vec<String> {
	SCOPE.with(|scope| scope.borrow().clone())
}

/// `check` with `uri` pushed onto the dynamic scope while it runs.
pub fn scoped_check(uri: String, check: Check) -> Check {
	Arc::new(move |v| with_scope(&uri, || check(v)))
}

/// `check` with `uri` pushed onto the dynamic scope while it runs (annotating).
pub fn scoped_annotating(uri: String, check: AnnotatingCheck) -> AnnotatingCheck {
	Arc::new(move |v, a| with_scope(&uri, || check(v, a)))
}

/// unevaluated* sees only the annotations of its own schema, never those of its siblings in the parent.
pub fn isolate_annotations(check: AnnotatingCheck) -> AnnotatingCheck {
	Arc::new(move |v, a| {
		let mut own = new_annotations();
		if !check(v, &mut own) {
			return false;
		}
		merge(a, &own);
		true
	})
}

/// The non-annotating keywords, then each annotating part in order.
pub fn annotate_all(plain: Check, parts: Vec<AnnotatingCheck>) -> AnnotatingCheck {
	Arc::new(move |v, a| {
		if !plain(v) {
			return false;
		}
		for part in &parts {
			if !part(v, a) {
				return false;
			}
		}
		true
	})
}

/// `properties`, `patternProperties` and `additionalProperties`.
pub fn annotate_object(
	props: Vec<(String, Check)>,
	patterns: Vec<(Arc<fancy_regex::Regex>, Check)>,
	additional: Option<Check>,
) -> AnnotatingCheck {
	Arc::new(move |v: &Value, a: &mut Annotations| {
		let Some(object) = v.as_object() else {
			return true;
		};
		let mut seen: Vec<String> = Vec::new();
		for (key, check) in &props {
			if let Some(value) = object.get(key) {
				if !check(value) {
					return false;
				}
				seen.push(key.clone());
			}
		}
		for (key, value) in object {
			let mut matched = props.iter().any(|(declared, _)| declared == key);
			for (pattern, check) in &patterns {
				if pattern.is_match(key).unwrap_or(false) {
					if !check(value) {
						return false;
					}
					matched = true;
					seen.push(key.clone());
				}
			}
			if !matched && let Some(additional) = &additional {
				if !additional(value) {
					return false;
				}
				seen.push(key.clone());
			}
		}
		for key in seen {
			add_prop(a, key);
		}
		true
	})
}

/// `prefixItems`/`items`/`additionalItems` and `contains` with its bounds.
pub fn annotate_array(
	prefix: Vec<Check>,
	rest: Option<Check>,
	contains: Option<Check>,
	min_contains: f64,
	max_contains: f64,
) -> AnnotatingCheck {
	Arc::new(move |v: &Value, a: &mut Annotations| {
		let Value::Array(items) = v else {
			return true;
		};
		let matched_prefix = items.len().min(prefix.len());
		for i in 0..matched_prefix {
			if !(prefix[i])(&items[i]) {
				return false;
			}
		}
		if let Some(rest) = &rest {
			for item in items.iter().skip(prefix.len()) {
				if !rest(item) {
					return false;
				}
			}
			a.all_items = true;
		}
		if matched_prefix > a.items {
			a.items = matched_prefix;
		}
		if let Some(contains) = &contains {
			let mut count = 0u64;
			for (i, item) in items.iter().enumerate() {
				if contains(item) {
					count += 1;
					add_index(a, i);
				}
			}
			if (count as f64) < min_contains || (count as f64) > max_contains {
				return false;
			}
		}
		true
	})
}

/// `anyOf` (or `oneOf` when `exactly_one`): every passing branch contributes its annotations.
pub fn annotate_any(branches: Vec<AnnotatingCheck>, exactly_one: bool) -> AnnotatingCheck {
	Arc::new(move |v, a| {
		let mut count = 0;
		for branch in &branches {
			let mut b = new_annotations();
			if branch(v, &mut b) {
				count += 1;
				merge(a, &b);
			}
		}
		if exactly_one { count == 1 } else { count > 0 }
	})
}

/// `if`, `then` and `else`: a passing `if` contributes its annotations even without `then`.
pub fn annotate_if(
	cond: AnnotatingCheck,
	then: Option<AnnotatingCheck>,
	otherwise: Option<AnnotatingCheck>,
) -> AnnotatingCheck {
	Arc::new(move |v, a| {
		let mut b = new_annotations();
		if cond(v, &mut b) {
			merge(a, &b);
			return then.as_ref().is_none_or(|then| then(v, a));
		}
		otherwise.as_ref().is_none_or(|otherwise| otherwise(v, a))
	})
}

/// One `dependentSchemas` entry.
pub fn annotate_dependent(key: String, check: AnnotatingCheck) -> AnnotatingCheck {
	Arc::new(move |v, a| match v {
		Value::Object(object) if object.contains_key(&key) => check(v, a),
		_ => true,
	})
}

/// `unevaluatedProperties`: every property no other keyword evaluated passes `check`.
pub fn unevaluated_properties(check: Check) -> AnnotatingCheck {
	Arc::new(move |v, a| {
		let Value::Object(object) = v else {
			return true;
		};
		if a.all_props {
			return true;
		}
		for (key, value) in object {
			let evaluated = a.props.as_ref().is_some_and(|props| props.contains(key));
			if !evaluated && !check(value) {
				return false;
			}
		}
		a.all_props = true;
		true
	})
}

/// `unevaluatedItems`: every item no other keyword evaluated passes `check`.
pub fn unevaluated_items(check: Check) -> AnnotatingCheck {
	Arc::new(move |v, a| {
		let Value::Array(items) = v else {
			return true;
		};
		if a.all_items {
			return true;
		}
		for (i, item) in items.iter().enumerate().skip(a.items) {
			let evaluated = a.indexes.as_ref().is_some_and(|indexes| indexes.contains(&i));
			if !evaluated && !check(item) {
				return false;
			}
		}
		a.all_items = true;
		true
	})
}

/// The declared keys of an object value, for tests.
pub fn object_keys(object: &Object) -> Vec<String> {
	object.keys().cloned().collect()
}

/// `isObject` for a plain value.
pub fn object_like(v: &Value) -> bool {
	is_object(v)
}
