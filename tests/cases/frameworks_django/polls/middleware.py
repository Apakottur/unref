# Django imports what the strings of a settings module name by their dotted paths.
class BaseTiming:
    # Django calls the hooks of the setting that names a subclass.
    def process_view(self, request, view, args, kwargs):
        pass


class Timing(BaseTiming):
    async_capable = False

    def process_request(self, request):
        pass

    def process_response(self, request, response):
        pass

    # It calls no other method, nor the hooks of other settings.
    def record(self):  # expect: 9 [unused-method]
        pass

    def db_for_read(self, model):  # expect: 9 [unused-method]
        pass


class Late:
    def process_template_response(self, request, response):
        pass


class Router:
    def db_for_write(self, model):
        pass

    def allow_relation(self, first, second):
        pass

    def process_request(self, request):  # expect: 9 [unused-method]
        pass


class LoginBackend:
    def get_user(self, user_id):
        pass

    def _get_user_permissions(self, user):
        pass

    def login_url(self):  # expect: 9 [unused-method]
        pass


def limit_filter():
    return None


class JsonHandler:
    def emit(self, record):
        pass

    def add_fields(self, record):  # expect: 9 [unused-method]
        pass


# The settings that `override_settings`, `modify_settings` and `settings.configure` are given.
class MailBackend:
    def send_messages(self, messages):
        pass

    def run_tests(self, labels):  # expect: 9 [unused-method]
        pass


class Extra:
    def process_exception(self, request, exception):
        pass


class Runner:
    def run_tests(self, labels):
        pass


# A setting that Django does not read calls no hooks.
class Breaker:
    def run_tests(self, labels):  # expect: 9 [unused-method]
        pass


# A string in a module that is not a settings module, in a function of a settings module, or given to
# another `configure`, names nothing that Django imports.
class Unnamed:  # expect: 7 [unused-class]
    pass


class InFunction:  # expect: 7 [unused-class]
    pass


class OtherConfigure:  # expect: 7 [unused-class]
    pass
