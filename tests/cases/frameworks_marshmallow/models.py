# What a schema dumps is not known, so the attributes that its fields read are matched by their names in
# every class.
class User:
    def __init__(self, name, profile):
        self.name = name
        self.profile = profile
        self.secret = name  # expect: 14 [unused-attribute]

    # Read by the `nickname` field.
    @property
    def nickname(self):
        return self.name

    # Not set by a dump.
    @nickname.setter
    def nickname(self, value):  # expect: 9 [unused-method]
        self.name = value

    # A `Method` field does not read the attribute of its name.
    @property
    def full_name(self):  # expect: 9 [unused-method]
        return self.name


class Profile:
    # Read through the `attribute` argument of a field, `profile.display_name`, in place of the name of
    # the field.
    display_name = "Ada"
    display = "Ada"  # expect: 5 [unused-attribute]


User("ada", Profile())
