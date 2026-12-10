from django.contrib import admin
from django.contrib.admin import register

from .models import Poll


class BaseAdmin(admin.ModelAdmin):
    def inherited_column(self, obj):
        return obj


# The admin reads the members that its options name, of the class or of its model.
class PollAdmin(BaseAdmin):
    list_display = ("title", "column", "inherited_column", "summary")
    readonly_fields = ["readonly"]
    search_fields = ["^choice__label"]
    actions = ["publish"]
    prepopulated_fields = {"slug": ("title",)}
    unused_attribute = 1  # expect: 5 [unused-attribute]

    def column(self, obj):
        return obj

    def readonly(self, obj):
        return obj

    def publish(self, request, queryset):
        return queryset

    # The admin calls the methods that `display` and `action` decorate.
    @admin.display(description="Votes")
    def votes(self, obj):
        return obj

    @admin.action
    def archive(self, request, queryset):
        return queryset

    def unused_method(self, obj):  # expect: 9 [unused-method]
        return obj


class Inline(admin.TabularInline):
    model = Poll
    fields = ["inline_column"]

    def inline_column(self, obj):
        return obj

    # Another class of the admin names it.
    def column(self, obj):  # expect: 9 [unused-method]
        return obj


# Not a class of the admin: its options are not read.
class Report:
    list_display = ["report_column"]  # expect: 5 [unused-attribute]

    def report_column(self, obj):  # expect: 9 [unused-method]
        return obj

    # Not a member of a model.
    def summary(self):  # expect: 9 [unused-method]
        return None


admin.site.register(Poll, PollAdmin)


# `register` registers the classes that it decorates with the default site or another one.
@admin.register(Poll)
class RegisteredAdmin(admin.ModelAdmin):
    pass


@register(Poll, site=admin.site)
class SiteAdmin(admin.ModelAdmin):
    pass


# Another decorator does not register a class.
@admin.display
class DisplayedAdmin(admin.ModelAdmin):  # expect: 7 [unused-class]
    pass
__all__ = ["Inline", "Report"]
