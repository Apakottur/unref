import django_filters

from .models import Poll


# The `FilterSet` of `django-filter` reads its filters and its `Meta` class, and calls the methods that
# its filters name.
class BaseFilter(django_filters.FilterSet):
    def filter_inherited(self, queryset, name, value):
        return queryset

    def unused_method(self, queryset, name, value):  # expect: 9 [unused-method]
        return queryset


class PollFilter(BaseFilter):
    title = django_filters.CharFilter(lookup_expr="icontains")
    text = django_filters.CharFilter(method="filter_text")
    inherited = django_filters.CharFilter(method="filter_inherited")
    unused_attribute = 1  # expect: 5 [unused-attribute]

    class Meta:
        model = Poll
        fields = ["title"]

    def filter_text(self, queryset, name, value):
        return queryset


# Not a filter set, nor a subclass of the filter set that names the method.
class Other:
    text = django_filters.CharFilter(method="filter_text")  # expect: 5 [unused-attribute]

    def filter_text(self, queryset, name, value):  # expect: 9 [unused-method]
        return queryset

    def filter_inherited(self, queryset, name, value):  # expect: 9 [unused-method]
        return queryset


__all__ = ["Other"]
