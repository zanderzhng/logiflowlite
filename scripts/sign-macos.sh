#!/bin/sh
set -eu
identity=${MACOS_SIGN_IDENTITY:--}
if [ "$identity" = "-" ]; then
  echo 'Using ad-hoc signing. Privacy grants may need renewal after updates.' >&2
fi
codesign --force --options runtime --sign "$identity" --identifier com.zanderzhng.logiflowlite "$1"
codesign --verify --strict "$1"
