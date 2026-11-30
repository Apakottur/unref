from django.urls import include, path

from polls import views

APPS = ["polls"]

# Django reads `urlpatterns` and the error handlers from the module that `ROOT_URLCONF` names.
urlpatterns = [
    path("polls/", include("polls.urls")),
    # An f-string names the modules that match its literal parts.
    *[path("api/", include(f"{app}.api_urls")) for app in APPS],
    # One with no literal part names no module.
    *[path("", include(f"{app}")) for app in APPS],
]
handler404 = views.not_found

# Not a name that Django reads.
app_name = "mysite"  # expect: 1 [unused-variable]
