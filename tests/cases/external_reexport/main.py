import extlib

# A class of the project that an installed package gives out under its own name is not followed through
# the package, so a member read from it counts as a read of every member of that name.
extlib.Model().read_through_installed_package()
