#!/bin/sh
rc=0
for args in "test" "test --no-default-features" "clippy --all-targets -- -D warnings" "clippy --no-default-features --all-targets -- -D warnings"; do
  echo "=== cargo $args"
  sh .spot-cargo.sh $args 2>&1 || rc=1
done
echo "=== pytest"
uv run --no-project --python 3.14t --with ./packages/doeff-job --with pytest python -I -m pytest -v --noconftest -p no:cacheprovider packages/doeff-job/tests 2>&1 || rc=1
exit $rc
