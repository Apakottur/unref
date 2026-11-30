# Django imports what the strings of a settings module name by their dotted paths.
class Timing:
    pass


class LoginBackend:
    pass


def limit_filter():
    return None


# The settings that `override_settings`, `modify_settings` and `settings.configure` are given.
class MailBackend:
    pass


class Extra:
    pass


class Runner:
    pass


# A string in a module that is not a settings module, in a function of a settings module, or given to
# another `configure`, names nothing that Django imports.
class Unnamed:  # expect: 7 [unused-class]
    pass


class InFunction:  # expect: 7 [unused-class]
    pass


class OtherConfigure:  # expect: 7 [unused-class]
    pass
