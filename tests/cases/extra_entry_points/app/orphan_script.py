from app.helpers import only_orphans  # expect: 1 [unused-module]

# Checking `__name__` does not make a module run: a script that is run is given in `extra-entry-points`.
if __name__ == "__main__":
    only_orphans()
