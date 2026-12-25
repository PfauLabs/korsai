# `unshared-pointer`

**Profile:** slop · **Severity:** error · **Category:** Ownership

Catches `Rc` and `Arc` values that never get a second owner. A reference count exists to share a value; when nobody clones the pointer, it only adds an allocation, and it tells readers to look for the other owner that does not exist. `Arc<Mutex<..>>` around every field is the usual case.

## What it catches

A production call that makes an `Rc<T>` or `Arc<T>` (`new`, `from`, `into`, `default`, `collect`) if no code of the workspace, tests, benches and examples included, ever:

- clones that pointer type, directly, with a struct or closure that holds it, or through a `T: Clone` bound, also one in the implementation that a trait method, an operator or a `for` loop leads to;
- takes a `Weak`, compares by address, counts, or unwraps it (`Arc::downgrade`, `Arc::ptr_eq`, `Arc::try_unwrap`, `Arc::make_mut`);
- hands it to a library that asks for it, or to generic code that names it `Arc<T>`.

One finding covers a pointer type, at the first place that makes one. An `Arc<Disk>` that becomes an `Arc<dyn Storage>` counts as shared when that one is. That one is shared when code clones it, or clones any pointer that becomes an `Arc<dyn Storage>`, such as the `Arc<FakeDisk>` that a test keeps.

```rust
pub struct SettingApplicator {
    registry: Arc<Mutex<Registry>>, // reported where it is made: nobody clones it
}
```

## Example

```text
error[unshared-pointer]: `app::main` makes an `Rc<FoundSettings>` that never gets a second owner
  --> app/src/main.rs:113:19
    |
113 |         settings: Rc::new(FoundSettings::default()),
    |                   ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
    = evidence: no code of the workspace, tests included, clones an `Rc<FoundSettings>`, takes a `Weak` to it or hands it to code that may
    = fix: hold the `FoundSettings` itself, or a `Box` of it where it needs a pointer
    = legit if: code for another platform or feature shares the `Rc`; then add `// korsai-ignore[unshared-pointer]: <reason>`
```

## How to fix

- Hold the value itself. Methods that take `&self` lend it as well as the pointer did.
- Use a `Box` for a `dyn Trait`, a slice, a recursive type, or a large value that moves a lot.
- For threads that end before the function does, `std::thread::scope` lends the value without a count.

## Exemptions & limitations

- **By type, not by value:** one clone of an `Arc<Config>` anywhere clears every `Arc<Config>`, so a type that is shared in one place and not in another is not reported.
- **Signatures:** pointers that a library's trait or function asks for, `self: Arc<Self>` methods, and types in the exported API of libraries that code outside the workspace can use stay silent.
- **Generic code:** a pointer made under a type parameter (`Arc<T>`) is not judged, nor is one that becomes an object of a library's trait with such a parameter (`Arc<dyn AsRef<[T]>>`). The parameters of a workspace trait do not count: a clone of an `Arc<dyn Bus<u8>>` clears every `Arc<dyn Bus<T>>`.
- **Scope:** production code only; test code and macro expansions make no findings, but what they clone counts.
- **Limitations:** code behind another `cfg` is not seen. The rule needs the facts of every package and is skipped when one does not compile.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[unshared-pointer]: <reason>` for the whole file):

```rust
// korsai-ignore[unshared-pointer]: <reason>
```
