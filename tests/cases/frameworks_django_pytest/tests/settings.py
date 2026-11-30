# pytest-django reads the settings module that `--ds` names in `addopts`.
SECRET_KEY = "secret"
ROOT_URLCONF = "tests.urls"

helper = 1  # expect: 1 [unused-variable]
