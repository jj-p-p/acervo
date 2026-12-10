# ADR-0011: offline reverse geocoding

Status: accepted. Date: 2026-10-27.

## Decision

- Data: GeoNames `cities15000` (cities with more than 15,000 inhabitants, CC BY 4.0) reduced
  to name, region, country, latitude and longitude, and country names in Spanish from Unicode
  CLDR (Unicode license). They are versioned already processed in `resources/geo/` with their
  attribution and are included in the installer.
- Search: 1-degree grid with ring search and haversine distance. The nearest city is assigned
  if it is less than 50 km away; otherwise, only the country of the nearest city within
  300 km; otherwise, nothing.
- Nothing goes out to the internet.
