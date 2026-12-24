//! A workaround for the NVIDIA driver (seen in 620.85.02).
//!
//! The driver keeps the libwayland functions it calls in one table for the
//! whole process. The first Wayland call on an instance fills it, and
//! destroying such an instance clears it, also when another instance still has
//! Wayland surfaces. The next surface query of that instance then calls a null
//! pointer. An application with one instance per D3D device, such as the EA app
//! under DXVK, crashes that way.
//!
//! Only an instance that has not made a Wayland call yet fills the table again,
//! so each destroyed instance needs a new spare one. The spare is never
//! destroyed, because that would clear the table; it takes a few kilobytes.
//! It comes straight from the driver: the loader holds its lock while it
//! destroys an instance.

use std::{
	ffi::{CStr, c_void},
	marker::PhantomData,
};

use ash::vk::{
	self, PFN_vkCreateInstance, PFN_vkEnumeratePhysicalDevices, PFN_vkGetInstanceProcAddr,
	PFN_vkGetPhysicalDeviceWaylandPresentationSupportKHR,
};

/// A driver instance that has not made a Wayland call yet.
pub struct Spare {
	physical_device: vk::PhysicalDevice,
	wayland_presentation_support: PFN_vkGetPhysicalDeviceWaylandPresentationSupportKHR,
}

/// The entry point of the NVIDIA driver, when the process has loaded it.
fn driver() -> Option<PFN_vkGetInstanceProcAddr> {
	// SAFETY: RTLD_NOLOAD only finds a library that is already loaded, and the
	// symbol has this signature by the loader's driver interface.
	unsafe {
		let library = libc::dlopen(c"libGLX_nvidia.so.0".as_ptr(), libc::RTLD_LAZY | libc::RTLD_NOLOAD);
		if library.is_null() {
			return None;
		}
		let symbol = libc::dlsym(library, c"vk_icdGetInstanceProcAddr".as_ptr());
		(!symbol.is_null()).then(|| std::mem::transmute::<*mut c_void, PFN_vkGetInstanceProcAddr>(symbol))
	}
}

impl Spare {
	/// Make a spare instance; `None` without the NVIDIA driver.
	pub fn new() -> Option<Self> {
		let get = driver()?;
		let load = |instance, name: &CStr| unsafe { get(instance, name.as_ptr()) };
		let extensions = [vk::KHR_SURFACE_NAME.as_ptr(), vk::KHR_WAYLAND_SURFACE_NAME.as_ptr()];
		let info = vk::InstanceCreateInfo {
			enabled_extension_count: extensions.len() as u32,
			pp_enabled_extension_names: extensions.as_ptr(),
			_marker: PhantomData,
			..Default::default()
		};
		// SAFETY: the driver's own functions, called with the types they are
		// defined with; `info` and the outputs live across the calls.
		unsafe {
			let create: PFN_vkCreateInstance = std::mem::transmute(load(vk::Instance::null(), c"vkCreateInstance")?);
			let mut instance = vk::Instance::null();
			let result = create(&info, std::ptr::null(), &mut instance);
			if result != vk::Result::SUCCESS {
				crate::log_warn!("cannot make a spare NVIDIA instance: {result:?}");
				return None;
			}
			let enumerate: PFN_vkEnumeratePhysicalDevices =
				std::mem::transmute(load(instance, c"vkEnumeratePhysicalDevices")?);
			let wayland_presentation_support = std::mem::transmute::<
				unsafe extern "system" fn(),
				PFN_vkGetPhysicalDeviceWaylandPresentationSupportKHR,
			>(load(
				instance,
				c"vkGetPhysicalDeviceWaylandPresentationSupportKHR",
			)?);
			let mut physical_device = vk::PhysicalDevice::null();
			let mut count = 1;
			// INCOMPLETE is fine: any device will do.
			let result = enumerate(instance, &mut count, &mut physical_device);
			(result.as_raw() >= 0 && count == 1).then_some(Self {
				physical_device,
				wayland_presentation_support,
			})
		}
	}

	/// Make the instance's first Wayland call, which fills the driver's table.
	///
	/// # Safety
	///
	/// `display` must be a live `wl_display*`.
	pub unsafe fn fill_wayland_table(self, display: *mut c_void) {
		unsafe { (self.wayland_presentation_support)(self.physical_device, 0, display.cast()) };
	}
}
