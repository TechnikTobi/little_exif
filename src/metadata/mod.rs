// Copyright © 2024-2026 Tobias J. Prisching <tobias.prisching@icloud.com> and CONTRIBUTORS
// See https://github.com/TechnikTobi/little_exif#license for licensing details

pub mod metadata_io;
pub mod iterator;
pub mod edit;
pub mod get;
pub mod set;

use std::io::Cursor;
use std::io::Read;
use std::io::Seek;
use std::io::Write;

use crate::endian::*;
use crate::general_file_io::io_error;
use crate::general_file_io::EXIF_HEADER;
use crate::ifd::ExifTagGroup;
use crate::ifd::ImageFileDirectory;
use crate::u8conversion::from_u8_vec_res_macro;
use crate::u8conversion::U8conversion;

#[derive(Clone, Debug)]
pub struct
Metadata
{
    endian:                 Endian,
    image_file_directories: Vec<ImageFileDirectory>
}

impl
Metadata
{

    /// Constructs a new, empty `Metadata` object.
    /// 
    /// This uses little endian notation by default.
    /// 
    /// # Examples
    /// ```no_run
    /// use little_exif::metadata::Metadata;
    ///
    /// let mut metadata: Metadata = Metadata::new();
    /// ```
    pub fn
    new
    ()
    -> Metadata
    {
        Metadata { endian: Endian::Little, image_file_directories: Vec::new() }
    }

    /// Creates an IFD in this struct if it does not exist yet.
    /// Also handles that parent IFDs are properly created if they don't exist
    /// yet but are required later on for the encoding process.
    pub fn
    create_ifd
    (
        &mut self,
        ifd_type:       ExifTagGroup,
        generic_ifd_nr: u32,
    )
    {
        if self.get_ifd(ifd_type, generic_ifd_nr).is_some()
        {
            return;
        }

        let new_ifd = ImageFileDirectory::new_with_tags(Vec::new(), ifd_type, generic_ifd_nr);
        
        if let Some((parent_ifd_group, _)) = new_ifd.get_offset_tag_for_parent_ifd()
        {
            self.create_ifd(parent_ifd_group, generic_ifd_nr);
        }

        self.image_file_directories.push(new_ifd);
        self.sort_data();
    }


    pub(crate) fn
    general_decoding_wrapper
    (
        raw_pre_decode_general: Result<Vec<u8>, std::io::Error>
    )
    -> Result<Metadata, std::io::Error>
    {
        if let Ok(pre_decode_general) = raw_pre_decode_general
        {
            let mut pre_decode_cursor = Cursor::new(&pre_decode_general);
            let     decoding_result   = Self::decode(&mut pre_decode_cursor);
            if let Ok((endian, image_file_directories)) = decoding_result
            {
                let mut data = Metadata { endian, image_file_directories };
                data.sort_data();
                return Ok(data);
            }
            else if let Err(decode_error) = decoding_result
            {
                log::error!("Error during decoding (1): {decode_error}");
                return Err(decode_error);
            }
            else
            {
                return io_error!(Other, "Unreachable code reached in Metadata::general_decoding_wrapper (1)");
            }
        }
        else if let Err(decode_error) = raw_pre_decode_general
        {
            log::error!("Error during decoding (2): {decode_error:?}");
            return Err(decode_error);
        }
        else
        {
            return io_error!(Other, "Unreachable code reached in Metadata::general_decoding_wrapper (2)");
        }
    }


    /// Assumes that the data is sorted according to `sort_data`
    pub fn
    encode
    (
        &self
    )
    -> Result<Vec<u8>, std::io::Error>
    {
        // Prepare offset information
        let mut ifds_with_offset_info_only: Vec<ImageFileDirectory> = Vec::new();

        for ifd in self.image_file_directories.iter()
        {
            ifds_with_offset_info_only.push(
                ImageFileDirectory::new_with_tags(
                    vec![], 
                    ifd.get_ifd_type(), 
                    ifd.get_generic_ifd_nr()
                )
            );
        }

        for ifd in self.image_file_directories.iter()
        {
            if let Some((parent_ifd_group, offset_tag)) = ifd.get_offset_tag_for_parent_ifd()
            {
                // Check if the parent IFD is already in the vector
                if let Some(parent_ifd) = ifds_with_offset_info_only
                    .iter_mut()
                    .find(|candidate_ifd| 
                        candidate_ifd.get_ifd_type()       == parent_ifd_group && 
                        candidate_ifd.get_generic_ifd_nr() == ifd.get_generic_ifd_nr()
                    )
                {
                    parent_ifd.set_tag(offset_tag);
                }
                else
                {
                    // This *can* happen! For example, take a new Metadata
                    // struct that is empty and insert a tag that belongs to
                    // the Exif SubIFD. Then, IFD0 is still missing in self,
                    // does *not* get inserted into `ifds_with_offset_info_only`
                    // and can thus not be found in the if let above. 
                    ifds_with_offset_info_only.push(
                        ImageFileDirectory::new_with_tags(
                            vec![offset_tag], 
                            parent_ifd_group,
                            ifd.get_generic_ifd_nr()
                        )
                    );
                }
            }
        }

        // Now traverse the IFDs, starting with the SubIFDs associated with 
        // IFD0, then IFD0 itself. Next, SubIFDs for IFD1, IFD1 itself, and
        // so on up to IFD-n.
        let generic_ifd_count = self.get_max_generic_ifd_number();
        
        let mut index_of_previous_ifds_link_section: Option<u64> = Some(4);

        let mut encode_vec     = Vec::from(self.endian.header());
        let mut current_offset = 8;

        for n in 0..=generic_ifd_count
        {
            let filter_result = self.image_file_directories.iter().filter(|ifd|
                ifd.get_generic_ifd_nr() == n &&
                ifd.get_ifd_type()       == ExifTagGroup::GENERIC
            ).collect::<Vec<&ImageFileDirectory>>();

            assert!(filter_result.len() <= 1);

            let Some(last_ifd) = filter_result.last() else { continue; };

            if let Ok((next_link_section, link_vec)) = last_ifd.encode_ifd(
                self, 
                &mut ifds_with_offset_info_only, 
                &mut encode_vec, 
                &mut current_offset
            )
            {
                if let Some(index) = index_of_previous_ifds_link_section
                {
                    let mut cursor = Cursor::new(&mut encode_vec);
                    cursor.set_position(index);
                    cursor.write_all(&link_vec)?;
                }

                index_of_previous_ifds_link_section = Some(next_link_section);
            }
        }

        Ok(encode_vec)
    }

    fn
    sort_data
    (
        &mut self
    )
    {
        self.image_file_directories.sort_by(
            |a, b|
            if a.get_generic_ifd_nr() != b.get_generic_ifd_nr()
            {
                a.get_generic_ifd_nr().cmp(&b.get_generic_ifd_nr())
            }
            else
            {
                if a.get_ifd_type() == b.get_ifd_type()
                {
                    panic!("Should not have two different IFDs with same group & number!");
                }
                if a.get_ifd_type() < b.get_ifd_type()
                {
                    std::cmp::Ordering::Less
                }
                else
                {
                    std::cmp::Ordering::Greater
                }
            }
        );
    }
 
    fn
    decode
    (
        data_cursor: &mut Cursor<&Vec<u8>>
    )
    -> Result<(Endian, Vec<ImageFileDirectory>), std::io::Error>
    {
        // Get the start position
        let mut data_start_position = data_cursor.position();

        // Check if this starts with the Exif header
        let mut first_6_bytes = vec![0u8; 6];
        data_cursor.read_exact(&mut first_6_bytes)?;

        let starts_with_exif_signature = (first_6_bytes == EXIF_HEADER);

        // If those 6 bytes are *not* "Exif  " then we need to rewind as these
        // six bytes should then be the endian information and magic number
        // Otherwise the cursor should now be advanced to this area
        if !starts_with_exif_signature
        {
            data_cursor.seek(std::io::SeekFrom::Current(-(EXIF_HEADER.len() as i64)))?;
        }
        else
        {
            // Otherwise we need to adjust the start position
            data_start_position += EXIF_HEADER.len() as u64;
        }


        // Determine endian
        let mut endian_buffer = vec![0u8; 2];
        data_cursor.read_exact(&mut endian_buffer)?;

        let endian = match endian_buffer[0..2]
        {
            [0x49, 0x49] => { Endian::Little },
            [0x4d, 0x4d] => { Endian::Big },
            [0x68, 0x74] => { return io_error!(Other, "Expected endian information, but found something that suspectedly is XMP data") }
            _            => { return io_error!(Other, format!("Illegal endian information: {:?}", endian_buffer)) } 
        };

        // Validate magic number
        let mut magic_number_buffer = vec![0u8; 2];
        data_cursor.read_exact(&mut magic_number_buffer)?;
        if !(
            (endian == Endian::Little && magic_number_buffer == [0x2a, 0x00]) ||
            (endian == Endian::Big    && magic_number_buffer == [0x00, 0x2a])
        )
        {
            return io_error!(Other, "Could not verify magic number!");
        }

        // Get offset to IFD0
        let mut ifd0_offset_buffer = vec![0u8; 4];
        data_cursor.read_exact(&mut ifd0_offset_buffer)?;
        let mut ifd_offset_option = Some(from_u8_vec_res_macro!(u32, &ifd0_offset_buffer, &endian)?);

        // Decode all the IFDs
        let mut ifds = Vec::new();
        let mut generic_ifd_nr = 0;
        let mut visited_offsets = std::collections::HashSet::new();
        while let Some(ifd_offset) = ifd_offset_option
        {
            // A link that leads back to an IFD already read would be followed
            // for ever, and so would a chain longer than any file has
            if !visited_offsets.insert(ifd_offset)
            {
                return io_error!(Other, "The chain of IFDs links back to an IFD that was already read!");
            }
            if generic_ifd_nr >= MAX_GENERIC_IFDS
            {
                return io_error!(Other, "The chain of IFDs is too long!");
            }

            data_cursor.set_position(data_start_position);
            data_cursor.seek(std::io::SeekFrom::Current(ifd_offset as i64))?;

            let decode_result = ImageFileDirectory::decode_ifd(
                data_cursor,
                data_start_position,
                &endian,
                &ExifTagGroup::GENERIC,
                generic_ifd_nr,
                &mut ifds
            );

            ifd_offset_option = decode_result?;

            generic_ifd_nr += 1;
        }



        return Ok((endian, ifds));
    }
}

impl
Default
for
Metadata
{
    fn 
    default() 
    -> Self 
    {
        Self::new()	
    }
}


/// The most IFDs in the chain that starts at IFD0 (one per page of a
/// multi-page TIFF) that are decoded
const MAX_GENERIC_IFDS: u32 = 4096;

#[cfg(test)]
mod tests 
{
    use std::fs::read;
    use std::io::Cursor;

use super::Metadata;

    /// A little endian TIFF header followed by IFDs that hold no tags, the one
    /// at index `i` linking to the IFD at index `next[i]` (or to none)
    fn tiff_of_empty_ifds(next: &[Option<usize>]) -> Vec<u8>
    {
        // An empty IFD is 2 bytes for the entry count and 4 for the link
        let offset_of = |i: usize| 8 + 6 * i as u32;
        let mut data = vec![0x49, 0x49, 0x2a, 0x00];
        data.extend_from_slice(&offset_of(0).to_le_bytes());
        for link in next
        {
            data.extend_from_slice(&0u16.to_le_bytes());
            data.extend_from_slice(&link.map_or(0, offset_of).to_le_bytes());
        }
        data
    }

    #[test]
    fn
    decode_stops_at_an_ifd_that_links_to_itself()
    {
        let data = tiff_of_empty_ifds(&[Some(0)]);
        assert!(Metadata::decode(&mut Cursor::new(&data)).is_err());
    }

    #[test]
    fn
    decode_stops_at_a_chain_that_links_back()
    {
        let data = tiff_of_empty_ifds(&[Some(1), Some(2), Some(0)]);
        assert!(Metadata::decode(&mut Cursor::new(&data)).is_err());
    }

    #[test]
    fn
    decode_stops_at_a_chain_that_is_far_too_long()
    {
        let count = super::MAX_GENERIC_IFDS as usize + 10;
        let next: Vec<Option<usize>> = (0..count).map(|i| (i + 1 < count).then_some(i + 1)).collect();
        let data = tiff_of_empty_ifds(&next);
        assert!(Metadata::decode(&mut Cursor::new(&data)).is_err());
    }

    #[test]
    fn
    decode_reads_a_chain_of_ifds_that_ends()
    {
        let data = tiff_of_empty_ifds(&[Some(1), Some(2), None]);
        let (_, ifds) = Metadata::decode(&mut Cursor::new(&data)).unwrap();
        assert_eq!(ifds.len(), 3);
    }

    #[test]
    fn
    new_test_1()
    -> Result<(), std::io::Error>
    {
        let image_data = read("tests/read_sample.tif").unwrap();

        Metadata::decode(&mut Cursor::new(&image_data))?;

        Ok(())
    }

    #[ignore]
    #[test]
    fn
    new_test_2()
    -> Result<(), std::io::Error>
    {
        // let image_data = read("tests/multi_page.tif").unwrap();
        let image_data = read("tests/multi_page_mod.tif").unwrap();

        let data = Metadata::decode(&mut Cursor::new(&image_data))?;

        for ifd in data.1
        {
            println!("{:?}", ifd);
        }

        Ok(())
    }
}
