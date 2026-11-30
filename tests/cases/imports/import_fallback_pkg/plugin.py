import sys

# The name is bound to a module outside the project, or to one of the project if that is missing.
try:
    import external_base as base
except ImportError:
    from . import base

if sys.platform == "win32":
    import external_compat as compat
else:
    from . import compat

try:
    from external_codec import Encoder
except ImportError:
    from .codec import Encoder

import unrelated_base as unrelated

base.want_class("x")
compat.native_path("x")
Encoder.encode(Encoder(), 1)
unrelated.want_class("x")
