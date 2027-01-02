%global debug_package %{nil}

Name:           spsearch
Version:        0.4.0
Release:        1%{?dist}
Summary:        Find documents by what they're about
License:        MIT
URL:            https://github.com/groverongo/spsearch
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  gcc
BuildRequires:  desktop-file-utils
BuildRequires:  pkgconfig(xkbcommon)

# Libraries loaded at run time and files the app needs, which rpmbuild can't detect
Requires:       vulkan-loader
Requires:       libwayland-client
Requires:       fontconfig
Requires:       hicolor-icon-theme
Recommends:     mesa-vulkan-drivers

%description
SPSearch is a desktop app that keeps track of directories and finds the
documents in them by what they're about.

%prep
%autosetup

%build
cargo build --release --locked

%install
install -Dpm755 target/release/spsearch -t %{buildroot}%{_bindir}
install -Dpm644 assets/app/spsearch.desktop -t %{buildroot}%{_datadir}/applications
install -Dpm644 assets/app/spsearch.png -t %{buildroot}%{_datadir}/icons/hicolor/512x512/apps
install -Dpm644 assets/app/spsearch.svg -t %{buildroot}%{_datadir}/icons/hicolor/scalable/apps
install -Dpm644 assets/app/spsearch-symbolic.svg -t %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/spsearch.desktop

%files
%license LICENSE
%{_bindir}/spsearch
%{_datadir}/applications/spsearch.desktop
%{_datadir}/icons/hicolor/512x512/apps/spsearch.png
%{_datadir}/icons/hicolor/scalable/apps/spsearch.svg
%{_datadir}/icons/hicolor/symbolic/apps/spsearch-symbolic.svg

%changelog
* Fri Jan 01 2027 groverongo <ugartegrover@gmail.com> - 0.4.0-1
- Process PDF, XLSX and DOCX documents once their formats are turned on in
  Settings
- Find modified documents, and choose which of them to process again
- Find renamed documents, which aren't embedded again

* Fri Jan 01 2027 groverongo <ugartegrover@gmail.com> - 0.3.1-1
- Show on the Inbox's entry in the sidebar how many notifications are waiting
  to be dismissed
- Show notifications on the desktop while the window is closed or inactive,
  and open the Inbox when one is clicked

* Fri Jan 01 2027 groverongo <ugartegrover@gmail.com> - 0.3.0-1
- Allow only one running instance, and show its window when launched again
- Add a tray icon
- New app icon
- Tell in a new Inbox page how processing and searches ended, even while the
  window was closed
- Show the steps of processing and searches, and how long each took, in the
  Audit page

* Sun Dec 27 2026 groverongo <ugartegrover@gmail.com> - 0.2.0-1
- Release 0.2.0
