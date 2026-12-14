import also_not_installed
import not_installed


# The package is not found, which is a warning by default and not a finding.
class Reported(not_installed.Base):
    pass


# An ignore comment at the class leaves the package out, and is not reported as unused.
class Ignored(also_not_installed.Base):  # unref: ignore[unresolved-import]
    pass


Reported()
Ignored()
