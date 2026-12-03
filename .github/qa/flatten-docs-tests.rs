
    #[test]
    fn matched_legacy_spool_copies_are_byte_identical() {
        let fixtures = [
            ("mixed", pdf_of(|doc| vec![soft_masked_page(doc), vector_page(doc)]), false, false),
            ("gray", pdf_of(|doc| vec![soft_masked_page(doc)]), true, true),
            (
                "rotated",
                pdf_of(|doc| {
                    let mut page = soft_masked_page(doc);
                    page.set("Rotate", Object::Int(90));
                    page.set("CropBox", Object::Array([50, 70, 550, 690].map(Object::Int).to_vec()));
                    vec![page]
                }),
                false,
                true,
            ),
        ];
        for (case, source, gray, every_sheet) in fixtures {
            let source = Arc::new(source);
            let before = baseline::flattened_for_job(source.clone(), 150.0, gray).expect("baseline flattened the fixture");
            let after = super::flattened_for_job(source, 150.0, gray).expect("candidate flattened the fixture");
            assert_eq!(before.every_sheet, every_sheet, "{case}");
            assert_eq!(after.every_sheet, every_sheet, "{case}");
            assert!(before.pdf == after.pdf, "{case}: the print-ready PDFs differ");
            if let Some(directory) = std::env::var_os("PDFCRAFT_FLATTEN_CAPTURE_DIR") {
                let directory = std::path::PathBuf::from(directory);
                std::fs::write(directory.join(format!("{case}-baseline.pdf")), &before.pdf).unwrap();
                std::fs::write(directory.join(format!("{case}-candidate.pdf")), &after.pdf).unwrap();
            }
        }
        let source = Arc::new(pdf_of(|doc| vec![vector_page(doc)]));
        assert!(baseline::flattened_for_job(source.clone(), 150.0, false).is_none());
        assert!(super::flattened_for_job(source, 150.0, false).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn v3_spool_composition_keeps_driver_private_settings_and_job_options() {
        use craft_print::{DriverSettings, rgb::DevMode};
        use crate::print::spool::{Duplex, Scaling};

        let mut bytes = vec![0; 228];
        bytes[68..70].copy_from_slice(&220u16.to_le_bytes());
        bytes[70..72].copy_from_slice(&8u16.to_le_bytes());
        bytes[227] = 0x5a;
        let settings = DriverSettings::new("QA private printer", DevMode::from_bytes(bytes).unwrap());
        let mut job = Job {
            printer: Some("QA private printer".into()),
            copies: 3,
            collate: false,
            duplex: Some(Duplex::ShortEdge),
            scaling: Scaling::Exact,
            grayscale: true,
            title: "QA frozen options".into(),
            options: vec![("InputSlot".into(), "Manual".into())],
            driver_settings: Some(settings.clone()),
            ..Job::default()
        };
        let source = pdf_of(|doc| vec![soft_masked_page(doc)]);
        let result = spooler_copy(source.clone(), &mut job, true);
        assert!(result != source);
        assert!(job.grayscale && job.grey_pages);
        assert!(job.driver_settings == Some(settings), "the job's opaque settings changed");
        assert_eq!(job.printer.as_deref(), Some("QA private printer"));
        assert_eq!(job.copies, 3);
        assert!(!job.collate);
        assert_eq!(job.duplex, Some(Duplex::ShortEdge));
        assert_eq!(job.scaling, Scaling::Exact);
        assert_eq!(job.options, [("InputSlot".to_string(), "Manual".to_string())]);
    }
