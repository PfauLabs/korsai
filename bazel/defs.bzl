"""Public Bazel rules and aspects for whole-workspace Rust linting with korsai."""

load("//bazel/private:aspect.bzl", _KorsaiInfo = "KorsaiInfo", _korsai_aspect = "korsai_aspect")
load("//bazel/private:check.bzl", _korsai_check = "korsai_check", _korsai_test = "korsai_test")
load("//bazel:toolchain.bzl", _KorsaiToolchainInfo = "KorsaiToolchainInfo", _korsai_toolchain = "korsai_toolchain")

KorsaiInfo = _KorsaiInfo
KorsaiToolchainInfo = _KorsaiToolchainInfo
korsai_aspect = _korsai_aspect
korsai_check = _korsai_check
korsai_test = _korsai_test
korsai_toolchain = _korsai_toolchain
