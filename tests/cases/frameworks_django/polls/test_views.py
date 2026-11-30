from django.test import override_settings


# `override_settings` names a module of root URLs by `ROOT_URLCONF`, as a decorator or a context
# manager.
@override_settings(ROOT_URLCONF="polls.decorated_urls")
def check_decorated():
    pass


def check_with():
    with override_settings(ROOT_URLCONF="polls.root_urls"):
        pass


# Another setting names no module of URLs.
@override_settings(OTHER_URLCONF="polls.other_urls")
def check_other():
    pass


check_decorated()
check_with()
check_other()
