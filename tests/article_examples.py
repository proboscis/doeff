"""How the article tests run an example that has to work on the published doeff and on this repository alike."""

# Every warning is an error but one. tools/verify_core_install.py also runs the examples on the published doeff, where
# await_handler is still a factory, so they write `await_handler()`: the call that this repository answers for one release
# with this DeprecationWarning (ADR-DOE-API-002, rule R3). Once a release has await_handler as a value, the examples write
# the value and the filter goes.
WARNINGS = ("-W", "error", "-W", "ignore:await_handler() is deprecated:DeprecationWarning")
