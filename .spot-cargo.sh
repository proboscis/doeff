#!/bin/sh
set -e
PY=$(uv run --no-project --python 3.14t python -c 'import sys; print(sys.executable)')
export PYO3_PYTHON="$PY"
LIBDIR=$("$PY" -c 'import sysconfig; print(sysconfig.get_config_var("LIBDIR"))')
export LD_LIBRARY_PATH="$LIBDIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export CARGO_BUILD_BUILD_DIR="$AGORA_SPOT_KEEP/cargo"
cd packages/doeff-job
cargo "$@"
