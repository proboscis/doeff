//! k_mod* (`module_islands`) counts a type with its parts — the types and values only its field declarations read. Gathering the fields of a wide state
//! record into record types of the same file neither makes a Bag Hub of it nor adds islands. What is not such a part is counted as before: the functions a
//! value lists, the children of a parent class without fields, a class with a method, a type a function reads too, the unrelated functions behind a wide type.

use doeff_linter::project::entity_cohesion::{analyze, ModuleCohesion, ModuleGraph};

fn module_graph(rel: &str, source: &str) -> ModuleGraph {
    let measured: ModuleCohesion = analyze(rel, source).expect("a source the reader reads");
    measured.module
}

fn hy(source: &str) -> ModuleGraph {
    module_graph("sample.hy", source)
}

fn names(island: &[&str]) -> Vec<String> {
    island.iter().map(|name| name.to_string()).collect()
}

const HEAD: &str = ";;; The state of a turn.\n\n";

/// The state record with its fields written out.
const FLAT: &str = r#"(defrecord Opened
  "Holds the turn."
  (setv #^ str name "")
  (setv #^ float swap-at 0.0)
  (setv #^ float basis-at 0.0)
  (setv #^ float home-at 0.0))

"#;

/// The same record with three fields gathered into record types, and a named default for each: six parts.
const GATHERED: &str = r#"(defrecord Swap
  "Holds the swap."
  (setv #^ float swap-at 0.0))

(defrecord Basis
  "Holds the basis."
  (setv #^ float basis-at 0.0))

(defrecord Home
  "Holds the home."
  (setv #^ float home-at 0.0))

(setv NO-SWAP (Swap))
(setv NO-BASIS (Basis))
(setv NO-HOME (Home))

(defrecord Opened
  "Holds the turn."
  (setv #^ str name "")
  (setv #^ Swap swap NO-SWAP)
  (setv #^ Basis basis NO-BASIS)
  (setv #^ Home home NO-HOME))

"#;

/// `count` functions that read the record and share nothing else.
fn readers(count: usize) -> String {
    (0..count).map(|i| format!("(defn tell-{i} [#^ Opened opened]\n  \"Tells {i}.\"\n  (str opened))\n\n")).collect()
}

#[test]
fn the_parts_of_a_type_do_not_make_it_a_hub() {
    // Five readers are one below the least degree of a hub; with the six parts the record touches eleven definitions.
    let flat = hy(&format!("{HEAD}{FLAT}{}", readers(5)));
    let gathered = hy(&format!("{HEAD}{GATHERED}{}", readers(5)));
    assert_eq!((flat.k_mod_star, flat.hubs.len()), (1, 0), "{flat:?}");
    assert_eq!((gathered.k_mod_star, gathered.hubs.len()), (1, 0), "{gathered:?}");
    assert_eq!(gathered.k_mod, flat.k_mod);
}

#[test]
fn the_parts_of_a_type_are_named_in_its_island() {
    let gathered = hy(&format!("{HEAD}{GATHERED}{}", readers(2)));
    assert_eq!(gathered.islands, vec![names(&["Basis", "Home", "NO_BASIS", "NO_HOME", "NO_SWAP", "Opened", "Swap", "tell_0", "tell_1"])]);
}

#[test]
fn a_hub_keeps_its_degree_and_its_islands_when_its_fields_are_gathered() {
    let flat = hy(&format!("{HEAD}{FLAT}{}", readers(8)));
    let gathered = hy(&format!("{HEAD}{GATHERED}{}", readers(8)));
    assert_eq!((flat.k_mod_star, flat.hubs[0].degree), (8, 8), "the unrelated functions behind the record: {flat:?}");
    assert_eq!((gathered.k_mod_star, gathered.hubs[0].degree), (8, 8), "{gathered:?}");
    assert_eq!(gathered.islands, flat.islands, "a part of a hub is no island, as the hub is none");
}

#[test]
fn the_functions_a_value_lists_are_islands() {
    let functions: String = (0..10).map(|i| format!("(defn make-{i} [at]\n  \"Makes {i}.\"\n  (+ at {i}))\n\n")).collect();
    let listed: Vec<String> = (0..10).map(|i| format!("make-{i}")).collect();
    let graph = hy(&format!("{HEAD}{functions}(setv MAKERS [{}])\n", listed.join(" ")));
    assert_eq!((graph.k_mod, graph.k_mod_star), (1, 10), "{graph:?}");
}

#[test]
fn the_children_of_a_parent_without_fields_are_islands() {
    let children: String = (0..8).map(|i| format!("(defclass Child{i} [Parent]\n  \"Child {i}.\"\n  #^ int at-{i})\n\n")).collect();
    let graph = hy(&format!("{HEAD}(defclass Parent []\n  \"A name for all.\")\n\n{children}"));
    assert_eq!(graph.k_mod_star, 8, "{graph:?}");
}

#[test]
fn a_type_read_by_more_than_its_owner_is_an_island_with_its_readers() {
    let other = "(defn swap-age [#^ Swap swap now]\n  \"Tells the age of a swap.\"\n  (- now swap.swap-at))\n";
    let graph = hy(&format!("{HEAD}{GATHERED}{}{other}", readers(8)));
    assert_eq!(graph.k_mod_star, 9, "{graph:?}");
    assert_eq!(graph.islands[0], names(&["NO_SWAP", "Swap", "swap_age"]), "{graph:?}");
}

/// The same module in the three languages: `Turn` is a hub of eight functions and one field holds a `Mark`, which has a method.
#[test]
fn a_type_with_a_method_is_an_island_of_its_own() {
    let functions = |write: &dyn Fn(usize) -> String| -> String { (0..8).map(write).collect() };
    let hy_method = format!(
        "{HEAD}(defclass Mark []\n  \"A mark.\"\n  #^ int at\n  (defn age [self now]\n    \"Tells the age.\"\n    (- now self.at)))\n\n(defrecord Opened\n  \"A turn.\"\n  #^ Mark mark)\n\n{}",
        readers(8)
    );
    let python = format!(
        "class Mark:\n    at: int = 0\n\n    def age(self, now):\n        return now - self.at\n\n\nclass Turn:\n    mark: Mark\n\n\n{}",
        functions(&|i| format!("def tell_{i}(turn: Turn):\n    return str(turn)\n\n\n"))
    );
    let rust = format!(
        "pub struct Mark {{\n    at: u32,\n}}\n\nimpl Mark {{\n    fn age(&self, now: u32) -> u32 {{\n        now - self.at\n    }}\n}}\n\npub struct Turn {{\n    mark: Mark,\n}}\n\n{}",
        functions(&|i| format!("pub fn tell_{i}(turn: &Turn) -> u32 {{\n    {i}\n}}\n\n"))
    );
    for (rel, source) in [("sample.hy", hy_method), ("sample.py", python), ("sample.rs", rust)] {
        let with_method = module_graph(rel, &source);
        assert_eq!(with_method.k_mod_star, 9, "{rel}: {with_method:?}");
        assert!(with_method.islands.contains(&names(&["Mark"])), "{rel}: {with_method:?}");
        let plain = source
            .replace("\n  (defn age [self now]\n    \"Tells the age.\"\n    (- now self.at)))", ")")
            .replace("\n    def age(self, now):\n        return now - self.at\n", "")
            .replace("impl Mark {\n    fn age(&self, now: u32) -> u32 {\n        now - self.at\n    }\n}\n", "");
        assert_ne!(plain, source, "{rel}");
        let without = module_graph(rel, &plain);
        assert_eq!(without.k_mod_star, 8, "the same type without the method is a part — {rel}: {without:?}");
    }
}

/// What only a method of the owner reads is not written in its fields: it stays a definition of its own.
#[test]
fn what_only_a_method_of_the_owner_reads_is_no_part() {
    let python_readers: String = (0..8).map(|i| format!("def tell_{i}(turn: Turn):\n    return str(turn)\n\n\n")).collect();
    let python = format!("class Mark:\n    at: int = 0\n\n\nclass Turn:\n    name: str\n\n    def mark(self):\n        return Mark()\n\n\n{python_readers}");
    let rust_readers: String = (0..8).map(|i| format!("pub fn tell_{i}(turn: &Turn) -> u32 {{\n    {i}\n}}\n\n")).collect();
    let rust = format!(
        "pub struct Mark {{\n    at: u32,\n}}\n\npub struct Turn {{\n    name: String,\n}}\n\nimpl Turn {{\n    fn mark(&self) -> Mark {{\n        Mark {{ at: 0 }}\n    }}\n}}\n\n{rust_readers}"
    );
    let hy = format!(
        "{HEAD}(defclass Mark []\n  \"A mark.\"\n  #^ int at)\n\n(defrecord Opened\n  \"A turn.\"\n  #^ str name\n  (defn mark [self]\n    \"Marks it.\"\n    (Mark 0)))\n\n{}",
        readers(8)
    );
    for (rel, source) in [("sample.py", python), ("sample.rs", rust), ("sample.hy", hy)] {
        let graph = module_graph(rel, &source);
        assert!(graph.islands.contains(&names(&["Mark"])), "{rel}: {graph:?}");
    }
}

/// A value or a type that holds a function is more than data written down.
#[test]
fn what_holds_a_function_is_no_part() {
    let python_readers: String = (0..8).map(|i| format!("def tell_{i}(turn: Turn):\n    return str(turn)\n\n\n")).collect();
    let python = format!("class Mark:\n    order = lambda self: 0\n\n\nclass Turn:\n    name: str\n    mark: Mark\n\n\n{python_readers}");
    let hy = format!("{HEAD}(defrecord Mark\n  \"A mark.\"\n  (setv #^ object order (fn [turn] 0)))\n\n(defrecord Opened\n  \"A turn.\"\n  #^ Mark mark)\n\n{}", readers(8));
    for (rel, source) in [("sample.py", python), ("sample.hy", hy)] {
        let graph = module_graph(rel, &source);
        assert!(graph.islands.contains(&names(&["Mark"])), "{rel}: {graph:?}");
    }
}

/// A default that only writes the word, and a call whose name starts with `def`, hold no function.
#[test]
fn a_word_that_looks_like_a_function_does_not_keep_a_part_out() {
    let python_readers: String = (0..8).map(|i| format!("def tell_{i}(turn: Turn):\n    return str(turn)\n\n\n")).collect();
    let python = |default: &str| format!("class Mark:\n    word: object = {default}\n\n\nclass Turn:\n    name: str\n    mark: Mark\n\n\n{python_readers}");
    let hy = |default: &str| {
        format!("{HEAD}(defrecord Mark\n  \"A mark.\"\n  (setv #^ object word {default}))\n\n(defrecord Opened\n  \"A turn.\"\n  #^ Mark mark)\n\n{}", readers(8))
    };
    let cases = [
        ("sample.py", python("'a lambda in words'"), 8),
        ("sample.py", python("field(default_factory=lambda: [])"), 9),
        ("sample.py", python("[make(at) for at in range(3) if (lambda: at)()]"), 9),
        ("sample.hy", hy("(defaultdict list)"), 8),
        ("sample.hy", hy("(field :default-factory (fn [] []))"), 9),
    ];
    for (rel, source, islands) in cases {
        let graph = module_graph(rel, &source);
        assert_eq!(graph.k_mod_star, islands, "{rel}: {source}\n{graph:?}");
    }
}

/// A chain of types down to one with a method, each read by the one above: no link of it is a part, and a chain of plain types is one part all the way.
#[test]
fn a_chain_of_types_is_a_part_only_when_all_of_it_is() {
    let chain = |last: &str| -> String {
        let links: String = (0..40).map(|i| format!("class Link{i}:\n    down: Link{}\n\n\n", i + 1)).collect();
        format!("{links}class Link40:\n    at: int = 0\n{last}\n\n")
    };
    let readers: String = (0..30).map(|i| format!("def tell_{i}(top: Link0):\n    return str(top)\n\n\n")).collect();
    let plain = module_graph("sample.py", &format!("{}{readers}", chain("")));
    assert_eq!((plain.k_mod_star, plain.hubs[0].degree), (30, 30), "{plain:?}");
    let acting = module_graph("sample.py", &format!("{}{readers}", chain("\n    def age(self):\n        return self.at\n")));
    assert_eq!((acting.k_mod_star, acting.hubs[0].degree), (31, 31), "{acting:?}");
}
