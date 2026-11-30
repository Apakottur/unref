# Django reads `urlpatterns` and `app_name` from a module that `include` names by an f-string.
app_name = "polls_api"
urlpatterns = []

# It reads the error handlers from the module of the root URLs only.
handler404 = None  # expect: 1 [unused-variable]
